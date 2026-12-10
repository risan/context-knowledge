//! Consolidation runs, repo checks and schedules.
//!
//! A run is one `consolidation` job. The server prepares the prompts, the model
//! proposes, and the server validates every proposal and applies the whole run
//! in one transaction (D4, D7).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::api::{
    ChangeView, CheckView, JobState, OperationView, RevertedView, RunReportView, RunSummary,
};
use crate::config::JobSettings;
use crate::consolidate::answer::{parse_answer, parse_expand, parse_review};
use crate::consolidate::prompt::{
    ANSWER_SYSTEM, EXPAND_SYSTEM, REVIEW_SYSTEM, ReviewEntry, pack_queries, pack_review,
};
use crate::consolidate::rules::{Side, loser_cut, merge_into, settle, settle_time, survivor};
use crate::consolidate::{
    Answer, BODY_CUT, Batch, BatchKind, ConsolidationProgress, InputCounts, ItemInput,
    MAX_CANDIDATES, MAX_INPUT_JOBS, MAX_NOTES, MAX_PROPOSALS, MAX_RECOMPUTES, MAX_REDOS,
    MAX_RUN_QUERIES, MAX_RUN_RECORDS, MAX_SWEEP_RECORDS, Op, Operation, QueryInput,
    SUMMARIES_SHOWN, SUMMARY_CUT, StoredReport, batch_items, claim_key,
};
use crate::correct::state_fingerprint;
use crate::embedding::Semantic;
use crate::extract::MAX_STEP_OUTPUT;
use crate::ids;
use crate::model::{
    Action, CONFLICTS_WITH, Change, Link, RecordState, SUPERSEDES, Source, Status, normalize_key,
};
use crate::store::jobs::{
    ClaimAttempt, JOB_COLUMNS, JobRow, load_job, provider_for, set_failed, set_pending,
};
use crate::store::records::{create_record_tx, load_record, write_version_tx};
use crate::store::similar::{CandidateQuery, candidates};
use crate::store::{Store, StoreError, StoredRecord};

pub const MERGED_INTO: &str = "merged_into";
pub const DERIVED_FROM: &str = "derived_from";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Schedule,
    Manual,
}

impl Trigger {
    pub fn as_str(&self) -> &'static str {
        match self {
            Trigger::Schedule => "schedule",
            Trigger::Manual => "manual",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartOutcome {
    Queued,
    Retried,
    Open,
}

impl StartOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            StartOutcome::Queued => "queued",
            StartOutcome::Retried => "retried",
            StartOutcome::Open => "open",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Applied,
    Recompute,
}

fn progress_of(row: &JobRow) -> Result<ConsolidationProgress, StoreError> {
    serde_json::from_str(&row.progress)
        .map_err(|error| StoreError::Data(format!("invalid consolidation progress JSON: {error}")))
}

fn write_progress(
    conn: &Connection,
    id: i64,
    progress: &ConsolidationProgress,
) -> Result<(), StoreError> {
    let text = serde_json::to_string(progress).map_err(|error| {
        StoreError::Data(format!(
            "cannot serialize the consolidation progress: {error}"
        ))
    })?;
    conn.execute(
        "UPDATE jobs SET progress = ?2 WHERE id = ?1",
        params![id, text],
    )?;

    Ok(())
}

pub(crate) fn is_current(status: Status) -> bool {
    matches!(
        status,
        Status::Unverified | Status::Confirmed | Status::Conflict
    )
}

pub(crate) fn is_frozen(
    conn: &Connection,
    id: &str,
    now: Timestamp,
    unused_days: i64,
) -> Result<bool, StoreError> {
    let cutoff = now - SignedDuration::from_secs(unused_days.max(0) * 24 * 60 * 60);
    let frozen: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM consolidation_changes
                        WHERE record_id = ?1 AND reverted_at IS NOT NULL AND reverted_at > ?2)",
        params![id, cutoff.to_string()],
        |row| row.get(0),
    )?;

    Ok(frozen)
}

/// Queues a new consolidation run; the caller holds the transaction.
fn insert_run(
    conn: &Connection,
    trigger: &str,
    unused_days: i64,
    now: Timestamp,
) -> Result<i64, StoreError> {
    let progress = ConsolidationProgress::start(unused_days);
    let progress_text = serde_json::to_string(&progress)
        .map_err(|error| StoreError::Data(format!("cannot serialize progress: {error}")))?;
    let now_text = now.to_string();
    conn.execute(
        "INSERT INTO jobs (job_type, state, order_at, step, progress, attempts, failures,
                           created_at, updated_at)
         VALUES ('consolidation', 'pending', ?1, 'review', ?2, 0, 0, ?1, ?1)",
        params![now_text, progress_text],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO consolidation_runs (job_id, trigger, created_at) VALUES (?1, ?2, ?3)",
        params![id, trigger, now_text],
    )?;

    Ok(id)
}

impl Store {
    pub fn start_consolidation(
        &mut self,
        trigger: Trigger,
        unused_days: i64,
        now: Timestamp,
    ) -> Result<(i64, StartOutcome), StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let existing: Option<(i64, String)> = transaction
            .query_row(
                "SELECT id, state FROM jobs WHERE job_type = 'consolidation' AND state <> 'done'
                 ORDER BY id LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        if let Some((id, state)) = existing {
            if state == JobState::Failed.as_str() {
                transaction.execute(
                    "UPDATE jobs SET state = 'pending', retry_at = NULL, lease = NULL,
                     lease_expires_at = NULL, worker = NULL,
                     progress = json_set(progress, '$.redos', 0), updated_at = ?2
                     WHERE id = ?1",
                    params![id, now.to_string()],
                )?;
                transaction.commit()?;

                return Ok((id, StartOutcome::Retried));
            }
            transaction.commit()?;

            return Ok((id, StartOutcome::Open));
        }

        let id = insert_run(&transaction, trigger.as_str(), unused_days, now)?;
        transaction.commit()?;

        Ok((id, StartOutcome::Queued))
    }

    pub fn consolidation_runs(&self, limit: usize) -> Result<Vec<RunSummary>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT cr.job_id, cr.trigger, cr.created_at, cr.applied_at, cr.report,
                    j.state, j.last_error, j.finished_at
             FROM consolidation_runs cr JOIN jobs j ON j.id = cr.job_id
             ORDER BY cr.job_id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })?;
        let mut summaries = Vec::new();
        for row in rows {
            let (run, trigger, created, applied, report, state, error, finished) = row?;
            let state = JobState::parse(&state)
                .ok_or_else(|| StoreError::Data("bad job state".to_string()))?;
            let report = report
                .as_deref()
                .and_then(|text| serde_json::from_str::<StoredReport>(text).ok())
                .unwrap_or_default();
            let changes = change_count(&self.conn, run)?;
            let reverted = reverted_count(&self.conn, run)?;
            let checks = check_count(&self.conn, run)?;
            summaries.push(RunSummary {
                run,
                trigger,
                state,
                created_at: parse_time(&created, "created_at")?,
                applied_at: optional_time(applied, "applied_at")?,
                finished_at: optional_time(finished, "finished_at")?,
                changes,
                reverted,
                gaps: report.gaps.len() as i64,
                checks,
                conflicts: report.conflicts.len() as i64,
                last_error: error,
            });
        }

        Ok(summaries)
    }

    pub fn consolidation_run_summary(&self, run: i64) -> Result<Option<RunSummary>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT cr.job_id, cr.trigger, cr.created_at, cr.applied_at, cr.report,
                    j.state, j.last_error, j.finished_at
             FROM consolidation_runs cr JOIN jobs j ON j.id = cr.job_id
             WHERE cr.job_id = ?1",
        )?;
        let row = statement
            .query_row([run], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                ))
            })
            .optional()?;
        let Some((run, trigger, created, applied, report, state, error, finished)) = row else {
            return Ok(None);
        };
        let state =
            JobState::parse(&state).ok_or_else(|| StoreError::Data("bad job state".to_string()))?;
        let report = report
            .as_deref()
            .and_then(|text| serde_json::from_str::<StoredReport>(text).ok())
            .unwrap_or_default();
        let changes = change_count(&self.conn, run)?;
        let reverted = reverted_count(&self.conn, run)?;
        let checks = check_count(&self.conn, run)?;

        Ok(Some(RunSummary {
            run,
            trigger,
            state,
            created_at: parse_time(&created, "created_at")?,
            applied_at: optional_time(applied, "applied_at")?,
            finished_at: optional_time(finished, "finished_at")?,
            changes,
            reverted,
            gaps: report.gaps.len() as i64,
            checks,
            conflicts: report.conflicts.len() as i64,
            last_error: error,
        }))
    }

    pub fn consolidation_report(&self, run: i64) -> Result<Option<RunReportView>, StoreError> {
        let Some(summary) = self.consolidation_run_summary(run)? else {
            return Ok(None);
        };
        let (report, _) = self.conn.query_row(
            "SELECT COALESCE(report, '{}') FROM consolidation_runs WHERE job_id = ?1",
            [run],
            |row| Ok((row.get::<_, String>(0)?, ())),
        )?;
        let stored: StoredReport = serde_json::from_str(&report).unwrap_or_default();
        let changes = change_views(&self.conn, run)?;
        let checks = check_views(&self.conn, run)?;

        Ok(Some(RunReportView {
            summary,
            inputs: stored.inputs,
            sweeps_unfinished: stored.sweeps_unfinished,
            changes,
            gaps: stored.gaps,
            checks,
            conflicts: stored.conflicts,
            notes: stored.notes,
            invalid: stored.invalid,
        }))
    }
}

impl Store {
    pub fn consolidation_status(
        &self,
        _now: Timestamp,
    ) -> Result<crate::api::ConsolidationStatus, StoreError> {
        let Some(last_run) = self.consolidation_runs(1)?.into_iter().next() else {
            return Ok(crate::api::ConsolidationStatus::default());
        };
        let mut changes = change_views(&self.conn, last_run.run)?;
        let more_changes = changes.len() > 50;
        changes.truncate(50);
        let report: Option<String> = self
            .conn
            .query_row(
                "SELECT report FROM consolidation_runs WHERE job_id = ?1",
                [last_run.run],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let mut gaps = report
            .as_deref()
            .and_then(|text| serde_json::from_str::<StoredReport>(text).ok())
            .unwrap_or_default()
            .gaps;
        gaps.truncate(20);
        let waiting_checks = crate::store::repo_checks::waiting_checks(&self.conn, 20)?;

        Ok(crate::api::ConsolidationStatus {
            last_run: Some(last_run),
            changes,
            more_changes,
            gaps,
            waiting_checks,
        })
    }
}

impl Store {
    pub fn prepare_schedules(
        &mut self,
        settings: &crate::config::ScheduleSettings,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        for (name, every, configured) in [
            ("consolidation", settings.consolidation.as_ref(), true),
            (
                "export",
                settings.export.as_ref(),
                settings.export_dir.is_some(),
            ),
        ] {
            let next = if configured {
                every.map(|every| (now + SignedDuration::from_secs(every.secs as i64)).to_string())
            } else {
                None
            };
            transaction.execute(
                "INSERT OR IGNORE INTO schedules (name, next_at) VALUES (?1, ?2)",
                params![name, next],
            )?;
            if let Some(every) = every.filter(|_| configured) {
                let latest = (now + SignedDuration::from_secs(every.secs as i64)).to_string();
                transaction.execute(
                    "UPDATE schedules SET next_at = ?2
                     WHERE name = ?1 AND (next_at IS NULL OR next_at > ?2)",
                    params![name, latest],
                )?;
            } else {
                transaction.execute(
                    "UPDATE schedules SET next_at = NULL WHERE name = ?1",
                    [name],
                )?;
            }
        }
        transaction.commit()?;

        Ok(())
    }

    pub fn due_schedules(&mut self, now: Timestamp) -> Result<Vec<String>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT name FROM schedules WHERE next_at IS NOT NULL AND next_at <= ?1
             ORDER BY name",
        )?;
        let rows = statement.query_map([now.to_string()], |row| row.get::<_, String>(0))?;

        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn schedule_ran(
        &mut self,
        name: &str,
        now: Timestamp,
        every: Option<&crate::config::Every>,
        run: Option<i64>,
        message: &str,
    ) -> Result<(), StoreError> {
        let next = every
            .map(|every| (now + SignedDuration::from_secs(every.secs as i64)).to_string())
            .unwrap_or_default();
        self.conn.execute(
            "INSERT INTO schedules (name, next_at, last_run, last_started_at, last_finished_at,
                                    last_message)
             VALUES (?1, NULLIF(?2, ''), ?3, ?4, ?4, ?5)
             ON CONFLICT (name) DO UPDATE SET
                 next_at = NULLIF(excluded.next_at, ''),
                 last_run = excluded.last_run,
                 last_started_at = excluded.last_started_at,
                 last_finished_at = excluded.last_finished_at,
                 last_message = excluded.last_message",
            params![
                name,
                next,
                run,
                now.to_string(),
                message.chars().take(500).collect::<String>()
            ],
        )?;

        Ok(())
    }

    pub fn schedule_started(
        &mut self,
        name: &str,
        now: Timestamp,
        every: Option<&crate::config::Every>,
    ) -> Result<(), StoreError> {
        let next = every
            .map(|every| (now + SignedDuration::from_secs(every.secs as i64)).to_string())
            .unwrap_or_default();
        self.conn.execute(
            "INSERT INTO schedules (name, next_at, last_started_at)
             VALUES (?1, NULLIF(?2, ''), ?3)
             ON CONFLICT (name) DO UPDATE SET
                 next_at = NULLIF(excluded.next_at, ''),
                 last_started_at = excluded.last_started_at",
            params![name, next, now.to_string()],
        )?;

        Ok(())
    }

    pub fn schedule_finished(
        &mut self,
        name: &str,
        now: Timestamp,
        every: Option<&crate::config::Every>,
        result: &str,
        message: &str,
    ) -> Result<(), StoreError> {
        let next = every
            .map(|every| (now + SignedDuration::from_secs(every.secs as i64)).to_string())
            .unwrap_or_default();
        self.conn.execute(
            "INSERT INTO schedules (name, next_at, last_finished_at, last_result, last_message)
             VALUES (?1, NULLIF(?2, ''), ?3, ?4, ?5)
             ON CONFLICT (name) DO UPDATE SET
                 next_at = NULLIF(excluded.next_at, ''),
                 last_finished_at = excluded.last_finished_at,
                 last_result = excluded.last_result,
                 last_message = excluded.last_message",
            params![
                name,
                next,
                now.to_string(),
                result,
                message.chars().take(500).collect::<String>()
            ],
        )?;

        Ok(())
    }

    pub fn schedule_status(
        &self,
        settings: &crate::config::ScheduleSettings,
        _now: Timestamp,
    ) -> Result<Vec<crate::api::ScheduleStatus>, StoreError> {
        let mut statuses = Vec::new();
        for (name, every, configured) in [
            ("consolidation", settings.consolidation.as_ref(), true),
            (
                "export",
                settings.export.as_ref(),
                settings.export_dir.is_some(),
            ),
        ] {
            type ScheduleRow = (
                Option<String>,
                Option<i64>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
            );
            let row: Option<ScheduleRow> = self
                .conn
                .query_row(
                    "SELECT next_at, last_run, last_started_at, last_finished_at,
                            last_result, last_message FROM schedules WHERE name = ?1",
                    [name],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                        ))
                    },
                )
                .optional()?;
            let (next_at, last_run, started, finished, result, message) = row.unwrap_or_default();
            let state = if every.is_none() {
                "off"
            } else if !configured {
                "not_configured"
            } else {
                "on"
            };
            let mut result = result;
            let mut message = message;
            if name == "consolidation"
                && let Some(run) = last_run
            {
                let job: Option<(String, Option<String>)> = self
                    .conn
                    .query_row(
                        "SELECT state, last_error FROM jobs WHERE id = ?1",
                        [run],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                if let Some((state, error)) = job {
                    result = Some(match state.as_str() {
                        "done" => "ok".to_string(),
                        "failed" => "failed".to_string(),
                        _ => "running".to_string(),
                    });
                    if state == "failed" {
                        message = error;
                    }
                }
            }
            statuses.push(crate::api::ScheduleStatus {
                name: name.to_string(),
                every: every.map(|every| every.text.clone()),
                state: state.to_string(),
                last_run,
                last_started_at: optional_time(started, "last_started_at")?,
                last_finished_at: optional_time(finished, "last_finished_at")?,
                last_result: result,
                last_message: message,
                next_at: optional_time(next_at, "next_at")?,
            });
        }

        Ok(statuses)
    }
}

fn parse_time(text: &str, field: &str) -> Result<Timestamp, StoreError> {
    text.parse()
        .map_err(|_| StoreError::Data(format!("invalid {field} timestamp {text:?}")))
}

fn optional_time(text: Option<String>, field: &str) -> Result<Option<Timestamp>, StoreError> {
    text.map(|text| parse_time(&text, field)).transpose()
}

fn change_count(conn: &Connection, run: i64) -> Result<i64, StoreError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM consolidation_changes WHERE run_job = ?1",
        [run],
        |row| row.get(0),
    )?)
}

fn reverted_count(conn: &Connection, run: i64) -> Result<i64, StoreError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM consolidation_changes WHERE run_job = ?1 AND reverted_at IS NOT NULL",
        [run],
        |row| row.get(0),
    )?)
}

pub(crate) fn check_count(conn: &Connection, run: i64) -> Result<i64, StoreError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM jobs WHERE job_type = 'repo_check'
         AND json_extract(progress, '$.run') = ?1",
        [run],
        |row| row.get(0),
    )?)
}

fn change_views(conn: &Connection, run: i64) -> Result<Vec<ChangeView>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT c.seq, c.record_id, COALESCE(r.title, ''), c.from_version, c.to_version,
                c.operations, c.created_at, c.reverted_at, c.reverted_by, c.reverted_version
         FROM consolidation_changes c LEFT JOIN records r ON r.id = c.record_id
         WHERE c.run_job = ?1 ORDER BY c.seq",
    )?;
    let rows = statement.query_map([run], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<i64>>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, Option<i64>>(9)?,
        ))
    })?;
    let mut changes = Vec::new();
    for row in rows {
        let (
            seq,
            record,
            title,
            from_version,
            to_version,
            operations,
            created_at,
            reverted_at,
            reverted_by,
            reverted_version,
        ) = row?;
        let operations: Vec<Operation> = serde_json::from_str(&operations).unwrap_or_default();
        let reverted = match reverted_at {
            Some(at) => Some(RevertedView {
                at: parse_time(&at, "reverted_at")?,
                by: reverted_by.unwrap_or_default(),
                version: reverted_version,
            }),
            None => None,
        };
        changes.push(ChangeView {
            seq,
            record,
            title,
            from_version,
            to_version,
            operations: operations
                .into_iter()
                .map(|operation| OperationView {
                    op: operation.op,
                    reason: operation.reason,
                    evidence: operation.evidence,
                })
                .collect(),
            created_at: parse_time(&created_at, "created_at")?,
            reverted,
        });
    }

    Ok(changes)
}

pub(crate) fn check_views(conn: &Connection, run: i64) -> Result<Vec<CheckView>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, record_id, state, step, stats, last_error, progress FROM jobs
         WHERE job_type = 'repo_check' AND json_extract(progress, '$.run') = ?1 ORDER BY id",
    )?;
    let rows = statement.query_map([run], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, String>(6)?,
        ))
    })?;
    let mut checks = Vec::new();
    for row in rows {
        let (job, record, state, step, stats, last_error, progress) = row?;
        let state =
            JobState::parse(&state).ok_or_else(|| StoreError::Data("bad job state".into()))?;
        let progress: Value = serde_json::from_str(&progress).unwrap_or(Value::Null);
        let stats: Option<Value> = stats.and_then(|text| serde_json::from_str::<Value>(&text).ok());
        checks.push(CheckView {
            job,
            record: record.unwrap_or_default(),
            repo: progress["repo"].as_str().unwrap_or("").to_string(),
            state,
            step,
            outcome: stats
                .as_ref()
                .and_then(|stats| stats["outcome"].as_str().map(str::to_string)),
            commit: stats
                .as_ref()
                .and_then(|stats| stats["commit"].as_str().map(str::to_string)),
            reason: progress["reason"].as_str().map(str::to_string),
            last_error,
        });
    }

    Ok(checks)
}

fn bind(
    conn: &Connection,
    progress: &mut ConsolidationProgress,
    now: Timestamp,
    max_jobs: i64,
    max_records: usize,
) -> Result<(), StoreError> {
    let watermark: i64 = conn.query_row(
        "SELECT COALESCE(MAX(cr.queries_to), 0)
         FROM consolidation_runs cr JOIN jobs j ON j.id = cr.job_id
         WHERE j.state = 'done'",
        [],
        |row| row.get(0),
    )?;

    let candidates_jobs: Vec<(i64, i64)> = {
        let mut statement = conn.prepare(
            "SELECT id, session_seq FROM jobs j
             WHERE job_type = 'extraction' AND state = 'done'
               AND j.session_seq IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM consolidation_inputs c WHERE c.extraction_job = j.id)
             ORDER BY id",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };

    let mut records: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut taken = 0usize;
    for (position, (job, session)) in candidates_jobs.iter().enumerate() {
        let record_ids: Vec<String> = conn
            .query_row(
                "SELECT record_ids FROM session_summaries WHERE session_seq = ?1",
                [session],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
            .unwrap_or_default();
        let mut fresh = Vec::new();
        for id in record_ids {
            if seen.contains(&id) {
                continue;
            }
            let status: Option<String> = conn
                .query_row("SELECT status FROM records WHERE id = ?1", [&id], |row| {
                    row.get(0)
                })
                .optional()?;
            let Some(status) = status else {
                continue;
            };
            let Some(status) = Status::parse(&status) else {
                continue;
            };
            if !is_current(status) {
                continue;
            }
            if is_frozen(conn, &id, now, progress.unused_days)? {
                progress.note(format!("record {id} was reverted recently; skipped"));
                continue;
            }
            seen.insert(id.clone());
            fresh.push(id);
        }

        let first = position == 0;
        if !first && (taken >= max_jobs as usize || records.len() + fresh.len() > max_records) {
            break;
        }
        progress.inputs.push(*job);
        if !progress.sessions.contains(session) {
            progress.sessions.push(*session);
        }
        records.extend(fresh);
        taken += 1;
    }
    let bound: HashSet<i64> = progress.inputs.iter().copied().collect();
    progress.left.jobs = candidates_jobs
        .iter()
        .filter(|(job, _)| !bound.contains(job))
        .count() as i64;
    progress.records = records;

    let mut query_rows: Vec<(i64, String, Option<String>, i64, String)> = {
        let mut statement = conn.prepare(
            "SELECT seq, query, repo, all_repos, at FROM zero_result_queries
             WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = statement.query_map(params![watermark, MAX_RUN_QUERIES as i64], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let selected = query_rows.len();
    let mut dedup: BTreeMap<(String, Option<String>, bool), QueryInput> = BTreeMap::new();
    for (seq, text, repo, all_repos, at) in query_rows.drain(..) {
        let key = (normalize_key(&text), repo.clone(), all_repos != 0);
        match dedup.get_mut(&key) {
            Some(existing) => {
                existing.seq = seq;
                existing.count += 1;
                existing.at = parse_time(&at, "at")?;
            }
            None => {
                dedup.insert(
                    key,
                    QueryInput {
                        seq,
                        text,
                        repo,
                        all_repos: all_repos != 0,
                        count: 1,
                        at: parse_time(&at, "at")?,
                        phrasings: Vec::new(),
                    },
                );
            }
        }
    }
    progress.queries = dedup.into_values().collect();
    progress.queries.sort_by_key(|query| query.seq);
    progress.queries_from = progress.queries.first().map(|query| query.seq);
    progress.queries_to = progress.queries.last().map(|query| query.seq);
    let remaining: i64 = conn.query_row(
        "SELECT COUNT(*) FROM zero_result_queries WHERE seq > ?1",
        [progress.queries_to.unwrap_or(watermark)],
        |row| row.get(0),
    )?;
    progress.left.queries = remaining.max(0);
    let _ = selected;
    progress.bound = true;

    Ok(())
}

fn summaries_for(
    conn: &Connection,
    sessions: &[i64],
    record_ids: &[String],
) -> Result<Vec<String>, StoreError> {
    if record_ids.is_empty() {
        return Ok(Vec::new());
    }
    let wanted: HashSet<&str> = record_ids.iter().map(String::as_str).collect();
    let mut summaries = Vec::new();
    for session in sessions {
        if summaries.len() >= SUMMARIES_SHOWN {
            break;
        }
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT summary, record_ids FROM session_summaries WHERE session_seq = ?1",
                [session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((summary, ids)) = row else {
            continue;
        };
        let ids: Vec<String> = serde_json::from_str(&ids).unwrap_or_default();
        if !ids.iter().any(|id| wanted.contains(id.as_str())) {
            continue;
        }
        summaries.push(summary.chars().take(SUMMARY_CUT).collect());
    }

    Ok(summaries)
}

#[allow(clippy::too_many_arguments)]
fn claim_step(
    conn: &Connection,
    row: &JobRow,
    progress: &mut ConsolidationProgress,
    step: &str,
    system: &str,
    prompt: String,
    provider: &str,
    worker: &str,
    settings: &JobSettings,
    now: Timestamp,
) -> Result<ClaimedStep, StoreError> {
    let lease = ids::new_lease();
    let expires = now + SignedDuration::from_secs(2 * settings.step_timeout_secs as i64);
    let progress_text = serde_json::to_string(progress).map_err(|error| {
        StoreError::Data(format!(
            "cannot serialize the consolidation progress: {error}"
        ))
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

    Ok(ClaimedStep {
        job: row.id,
        lease,
        job_type: row.job_type.clone(),
        step: step.to_string(),
        provider: provider.to_string(),
        timeout_secs: settings.step_timeout_secs,
        system: system.to_string(),
        prompt,
    })
}

use crate::api::ClaimedStep;

pub(crate) fn claim_consolidation(
    conn: &Connection,
    semantic: Option<&Semantic>,
    worker: &str,
    offers: &[crate::api::ProviderOffer],
    settings: &JobSettings,
    now: Timestamp,
) -> Result<Option<ClaimAttempt>, StoreError> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {JOB_COLUMNS} FROM jobs WHERE state = 'pending'
                 AND job_type = 'consolidation' ORDER BY id LIMIT 1"
            ),
            [],
            crate::store::jobs::job_row,
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(None);
    };
    let Some((provider, max_input_chars)) = provider_for("consolidation", settings, offers) else {
        return Ok(None);
    };

    let mut progress = progress_of(&row)?;
    if !progress.bound {
        bind(conn, &mut progress, now, MAX_INPUT_JOBS, MAX_RUN_RECORDS)?;
    }

    loop {
        if let Some(batch) = progress.batch.clone()
            && !batch.prompt.is_empty()
        {
            let (step, system) = match batch.kind {
                BatchKind::Review => ("review", REVIEW_SYSTEM),
                BatchKind::Expand => ("expand", EXPAND_SYSTEM),
                BatchKind::Answer => ("answer", ANSWER_SYSTEM),
            };
            let needed = batch.prompt.chars().count() + system.chars().count() + 40;
            if needed > max_input_chars {
                rewind_batch(&mut progress, &batch);
                progress.batch = None;
                write_progress(conn, row.id, &progress)?;
                continue;
            }
            let step = claim_step(
                conn,
                &row,
                &mut progress,
                step,
                system,
                batch.prompt,
                &provider,
                worker,
                settings,
                now,
            )?;

            return Ok(Some(ClaimAttempt::Claimed(Box::new(step))));
        }
        if progress.next_record < progress.records.len() {
            let start_record = progress.next_record;
            // A passage miss names this run, so the server prepares its texts
            // outside the store lock and claims again.
            let pack = review_pack(conn, semantic, &mut progress, max_input_chars, now)
                .map_err(|error| error.in_job(row.id))?;
            if let Some(pack) = pack {
                progress.batch = Some(Batch {
                    kind: BatchKind::Review,
                    handles: pack.handles,
                    items: pack.items,
                    prompt: pack.prompt.clone(),
                    start_record,
                });
                let step = claim_step(
                    conn,
                    &row,
                    &mut progress,
                    "review",
                    REVIEW_SYSTEM,
                    pack.prompt,
                    &provider,
                    worker,
                    settings,
                    now,
                )?;

                return Ok(Some(ClaimAttempt::Claimed(Box::new(step))));
            }
            continue;
        }

        if progress.queries[progress.next_expand..]
            .iter()
            .any(|query| query.phrasings.is_empty())
        {
            let pending: Vec<(usize, &str, Vec<&StoredRecord>)> = progress
                .queries
                .iter()
                .enumerate()
                .filter(|(index, query)| {
                    *index >= progress.next_expand && query.phrasings.is_empty()
                })
                .map(|(index, query)| (index, query.text.as_str(), Vec::new()))
                .collect();
            if let Some(pack) = pack_queries(BatchKind::Expand, &pending, max_input_chars) {
                progress.batch = Some(Batch {
                    kind: BatchKind::Expand,
                    handles: pack.handles,
                    items: pack.items,
                    prompt: pack.prompt.clone(),
                    start_record: 0,
                });
                let step = claim_step(
                    conn,
                    &row,
                    &mut progress,
                    "expand",
                    EXPAND_SYSTEM,
                    pack.prompt,
                    &provider,
                    worker,
                    settings,
                    now,
                )?;

                return Ok(Some(ClaimAttempt::Claimed(Box::new(step))));
            }
            // The first pending query does not fit an empty batch: it is
            // answered without phrasings.
            progress.next_expand = pending[0].0 + 1;
        }

        if progress.next_answer < progress.queries.len() {
            let mut work: Vec<(usize, Vec<StoredRecord>)> = Vec::new();
            let mut index = progress.next_answer;
            while index < progress.queries.len() && work.len() < batch_items(max_input_chars) {
                let found = query_candidates(conn, semantic, &progress.queries[index])
                    .map_err(|error| error.in_job(row.id))?;
                if found.is_empty() {
                    if !progress.gaps.contains(&index) {
                        progress.gaps.push(index);
                    }
                    index += 1;
                    continue;
                }
                work.push((index, found));
                index += 1;
            }
            progress.next_answer = index;
            if work.is_empty() {
                continue;
            }
            let pool: Vec<StoredRecord> = work
                .iter()
                .flat_map(|(_, records)| records.iter().cloned())
                .collect();
            let mut queries = Vec::new();
            let mut offset = 0usize;
            for (query_index, records) in &work {
                let refs: Vec<&StoredRecord> =
                    pool[offset..offset + records.len()].iter().collect();
                offset += records.len();
                queries.push((
                    *query_index,
                    progress.queries[*query_index].text.as_str(),
                    refs,
                ));
            }
            let Some(pack) = pack_queries(BatchKind::Answer, &queries, max_input_chars) else {
                // The first query does not fit an empty batch even with one
                // candidate; apply reports it as a gap.
                progress.next_answer = work[0].0 + 1;
                continue;
            };
            if let Some(cut) = pack.cut {
                let note = format!(
                    "query {:?} was asked with {} of {} candidates; {} left out to fit the prompt",
                    progress.queries[cut.query].text,
                    cut.asked,
                    cut.total,
                    cut.total - cut.asked
                );
                if !progress.notes.contains(&note) {
                    // A cut is bounded by MAX_RUN_QUERIES and the report must say
                    // what was left out, so the notes cap does not apply.
                    progress.notes.push(note);
                }
            }
            // A batch is a prefix of the work, so the queries after it are
            // collected again for the next batch.
            if let Some(last) = batch_items_queries(&pack.items).max() {
                progress.next_answer = last + 1;
            }
            progress.batch = Some(Batch {
                kind: BatchKind::Answer,
                handles: pack.handles,
                items: pack.items,
                prompt: pack.prompt.clone(),
                start_record: 0,
            });
            let step = claim_step(
                conn,
                &row,
                &mut progress,
                "answer",
                ANSWER_SYSTEM,
                pack.prompt,
                &provider,
                worker,
                settings,
                now,
            )?;

            return Ok(Some(ClaimAttempt::Claimed(Box::new(step))));
        }

        match apply_with_savepoint(conn, &row, &mut progress, now, MAX_SWEEP_RECORDS)? {
            ApplyOutcome::Applied => return Ok(Some(ClaimAttempt::Again)),
            ApplyOutcome::Recompute => continue,
        }
    }
}

fn review_pack(
    conn: &Connection,
    semantic: Option<&Semantic>,
    progress: &mut ConsolidationProgress,
    max_input_chars: usize,
    now: Timestamp,
) -> Result<Option<crate::consolidate::prompt::ReviewPack>, StoreError> {
    let start = progress.next_record;
    let mut pool: Vec<StoredRecord> = Vec::new();
    let mut entry_indexes: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut scanned_ids = Vec::new();
    let mut scanned = 0usize;
    while progress.next_record < progress.records.len() && scanned < batch_items(max_input_chars) {
        let id = progress.records[progress.next_record].clone();
        progress.next_record += 1;
        scanned += 1;
        scanned_ids.push(id.clone());
        let Some(head) = load_record(conn, &id, None)? else {
            progress.note(format!("record {id} disappeared; skipped"));
            continue;
        };
        if !is_current(head.state.status) {
            progress.note(format!("record {id} is no longer current; skipped"));
            continue;
        }
        if is_frozen(conn, &id, now, progress.unused_days)? {
            progress.note(format!("record {id} was reverted recently; skipped"));
            continue;
        }
        let found = candidates(
            conn,
            semantic,
            &head.state.content.scope,
            &CandidateQuery::of(&head.state.content),
            MAX_CANDIDATES + 1,
        )?;
        let mut group = Vec::new();
        for candidate in found {
            if candidate.id == head.id
                || !is_current(candidate.state.status)
                || is_frozen(conn, &candidate.id, now, progress.unused_days)?
            {
                continue;
            }
            if group.len() >= MAX_CANDIDATES {
                break;
            }
            group.push(candidate);
        }
        let record_index = pool.len();
        pool.push(head);
        let mut candidate_indexes = Vec::new();
        for candidate in group {
            candidate_indexes.push(pool.len());
            pool.push(candidate);
        }
        entry_indexes.push((record_index, candidate_indexes));
    }

    if entry_indexes.is_empty() {
        return Ok(None);
    }
    let entries: Vec<ReviewEntry<'_>> = entry_indexes
        .iter()
        .map(|(record, candidates)| ReviewEntry {
            record: &pool[*record],
            candidates: candidates.iter().map(|index| &pool[*index]).collect(),
        })
        .collect();
    let summaries = summaries_for(conn, &progress.sessions, &scanned_ids)?;
    let Some(pack) = pack_review(&entries, &summaries, max_input_chars) else {
        for (record, _) in &entry_indexes {
            progress.note(format!(
                "record {} is too large for the review prompt; skipped",
                pool[*record].id
            ));
        }

        return Ok(None);
    };
    let packed: HashSet<String> = pack
        .items
        .iter()
        .filter_map(|item| match &item.input {
            ItemInput::Record(id) => Some(id.clone()),
            ItemInput::Query(_) => None,
        })
        .collect();
    // A record left out only because the batch filled waits for the next
    // batch; only one too large for an empty batch is skipped.
    let mut requeued: HashSet<String> = HashSet::new();
    for (record, _) in &entry_indexes {
        let id = &pool[*record].id;
        if packed.contains(id) {
            continue;
        }
        let alone = ReviewEntry {
            record: &pool[*record],
            candidates: Vec::new(),
        };
        if pack_review(&[alone], &[], max_input_chars).is_some() {
            requeued.insert(id.clone());
        } else {
            progress.note(format!(
                "record {id} is too large for the review prompt; skipped"
            ));
        }
    }
    if !requeued.is_empty() {
        let end = progress.next_record;
        let (waiting, done): (Vec<String>, Vec<String>) = progress.records[start..end]
            .iter()
            .cloned()
            .partition(|id| requeued.contains(id));
        let waiting_count = waiting.len();
        progress
            .records
            .splice(start..end, done.into_iter().chain(waiting));
        progress.next_record = end - waiting_count;
    }

    Ok(Some(pack))
}

/// The passage texts the next claim of a run searches with: the records its next
/// review batch scans, or once they are all reviewed, each query still to answer
/// with its phrasings. An unbound run is bound on a copy, read-only, with the
/// same `now` its claim uses, so its first request prepares its first batch.
/// Records one consolidation claim reviews for a worker offering `offers`:
/// the batch the routed provider's budget allows.
pub fn consolidation_batch(settings: &JobSettings, offers: &[crate::api::ProviderOffer]) -> usize {
    provider_for("consolidation", settings, offers)
        .map_or(crate::consolidate::MIN_BATCH_ITEMS, |(_, chars)| {
            batch_items(chars)
        })
}

pub(crate) fn run_passages(
    conn: &Connection,
    row: &JobRow,
    batch: usize,
    now: Timestamp,
) -> Result<Vec<String>, StoreError> {
    let mut progress = progress_of(row)?;
    if !progress.bound {
        bind(conn, &mut progress, now, MAX_INPUT_JOBS, MAX_RUN_RECORDS)?;
    }
    let mut texts = Vec::new();
    if progress.next_record < progress.records.len() {
        let end = (progress.next_record + batch).min(progress.records.len());
        for id in &progress.records[progress.next_record..end] {
            if let Some(record) = load_record(conn, id, None)? {
                let content = &record.state.content;
                texts.push(crate::embedding::record_text(
                    &content.title,
                    &content.aliases.join("\n"),
                    &content.body,
                ));
            }
        }

        return Ok(texts);
    }
    for query in progress.queries.iter().skip(progress.next_answer) {
        for text in std::iter::once(&query.text).chain(query.phrasings.iter()) {
            texts.push(crate::embedding::record_text(text, "", ""));
        }
    }

    Ok(texts)
}

pub(crate) fn query_candidate_lists(
    conn: &Connection,
    semantic: Option<&Semantic>,
    query: &QueryInput,
) -> Result<Vec<Vec<StoredRecord>>, StoreError> {
    let scopes: Vec<String> = if query.all_repos {
        let mut statement = conn.prepare("SELECT DISTINCT scope FROM records ORDER BY scope")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>()?
    } else {
        let mut scopes = Vec::new();
        if let Some(repo) = &query.repo {
            scopes.push(crate::repo::canonical_identity(repo).unwrap_or_else(|| repo.clone()));
        }
        scopes.push("global".to_string());
        scopes
    };
    // The query text and each phrasing are searched on their own (D13), so a
    // long query cannot crowd a phrasing's terms out of one combined search.
    let searches: Vec<CandidateQuery> = std::iter::once(&query.text)
        .chain(query.phrasings.iter())
        .map(|text| CandidateQuery {
            title: text.clone(),
            aliases: Vec::new(),
            body: String::new(),
        })
        .collect();
    // Each search keeps at most `cap` records whatever the number of scopes,
    // so an `all_repos` query holds a bounded set while the store is locked.
    let cap = crate::consolidate::QUERY_CANDIDATES * 2;
    let mut lists = Vec::new();
    for search in &searches {
        let mut list = Vec::new();
        for scope in &scopes {
            if list.len() >= cap {
                break;
            }
            list.extend(candidates(conn, semantic, scope, search, cap - list.len())?);
        }
        lists.push(list);
    }

    Ok(lists)
}

fn query_candidates(
    conn: &Connection,
    semantic: Option<&Semantic>,
    query: &QueryInput,
) -> Result<Vec<StoredRecord>, StoreError> {
    let lists = query_candidate_lists(conn, semantic, query)?;
    let mut lists: Vec<std::vec::IntoIter<StoredRecord>> =
        lists.into_iter().map(Vec::into_iter).collect();
    // Take the searches' results in turn, so every phrasing contributes its
    // best candidates before any search contributes its weaker ones.
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    loop {
        let mut took_any = false;
        for list in &mut lists {
            let Some(record) = list.next() else {
                continue;
            };
            took_any = true;
            if seen.insert(record.id.clone()) {
                found.push(record);
            }
            if found.len() >= crate::consolidate::QUERY_CANDIDATES {
                return Ok(found);
            }
        }
        if !took_any {
            return Ok(found);
        }
    }
}

fn apply_with_savepoint(
    conn: &Connection,
    row: &JobRow,
    progress: &mut ConsolidationProgress,
    now: Timestamp,
    sweep_budget: usize,
) -> Result<ApplyOutcome, StoreError> {
    conn.execute_batch("SAVEPOINT consolidation_apply")?;
    match apply_run(conn, row, progress, now, sweep_budget) {
        Ok(outcome) => {
            conn.execute_batch("RELEASE consolidation_apply")?;

            Ok(outcome)
        }
        Err(StoreError::Busy(error)) => Err(StoreError::Busy(error)),
        Err(error) => {
            conn.execute_batch("ROLLBACK TO consolidation_apply; RELEASE consolidation_apply")?;
            let mut row = load_job(conn, row.id)?
                .ok_or_else(|| StoreError::NotFound(format!("no job {}", row.id)))?;
            let message = format!("apply failed: {error}");
            let _ = set_failed(conn, &mut row, &message, now)?;

            Ok(ApplyOutcome::Applied)
        }
    }
}

#[derive(Clone)]
struct Working {
    original: RecordState,
    state: RecordState,
    head_version: i64,
    created_at: Timestamp,
    ops: Vec<Operation>,
}

impl Working {
    fn changed(&self) -> bool {
        self.original != self.state
    }

    fn op(&mut self, op: &str, reason: &str, evidence: Vec<String>) {
        self.ops.push(Operation {
            op: op.to_string(),
            reason: reason.to_string(),
            evidence,
        });
    }
}

struct Created {
    id: String,
    ops: Vec<Operation>,
}

struct Applier<'a> {
    conn: &'a Connection,
    run: i64,
    now: Timestamp,
    unused_days: i64,
    works: BTreeMap<String, Working>,
    created: Vec<Created>,
    merged: BTreeMap<String, String>,
    notes: Vec<String>,
    conflicts: Vec<String>,
    gaps: Vec<usize>,
    seq: i64,
    changes: i64,
    checks: i64,
    sweeps_unfinished: BTreeSet<String>,
}

impl<'a> Applier<'a> {
    fn note(&mut self, note: String) {
        if self.notes.len() < MAX_NOTES {
            self.notes.push(note);
        }
    }

    fn frozen(&self, id: &str) -> Result<bool, StoreError> {
        is_frozen(self.conn, id, self.now, self.unused_days)
    }

    fn load(&mut self, id: &str) -> Result<bool, StoreError> {
        if self.works.contains_key(id) {
            return Ok(true);
        }
        if self.frozen(id)? {
            return Ok(false);
        }
        let Some(record) = load_record(self.conn, id, None)? else {
            return Ok(false);
        };
        self.works.insert(
            id.to_string(),
            Working {
                original: record.state.clone(),
                state: record.state,
                head_version: record.version,
                created_at: record.created_at,
                ops: Vec::new(),
            },
        );

        Ok(true)
    }

    /// Whether the stored head of `id` is current, read without its state.
    fn stored_current(&self, id: &str) -> Result<bool, StoreError> {
        let current: Option<bool> = self
            .conn
            .query_row(
                "SELECT status IN ('unverified', 'confirmed', 'conflict') FROM records
                 WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;

        Ok(current.unwrap_or(false))
    }

    fn has_ops(&self, id: &str) -> bool {
        self.works
            .get(id)
            .is_some_and(|working| !working.ops.is_empty())
    }

    fn head_record(&self, id: &str) -> Option<StoredRecord> {
        let working = self.works.get(id)?;
        let mut record = crate::store::StoredRecord {
            id: id.to_string(),
            version: working.head_version,
            current_version: working.head_version,
            state: working.original.clone(),
            created_at: working.created_at,
            updated_at: working.created_at,
            change: Change {
                action: Action::Consolidate,
                device: None,
                restored_from: None,
            },
        };
        record.state = working.original.clone();

        Some(record)
    }

    fn trust(&self, id: &str) -> Result<u8, StoreError> {
        let Some(working) = self.works.get(id) else {
            return Ok(0);
        };
        match working.state.status {
            Status::Confirmed => Ok(1),
            Status::Conflict => {
                let previous: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT status FROM record_versions WHERE record_id = ?1
                         AND status <> 'conflict' ORDER BY version DESC LIMIT 1",
                        [id],
                        |row| row.get(0),
                    )
                    .optional()?;
                Ok(u8::from(previous.as_deref() == Some("confirmed")))
            }
            _ => Ok(0),
        }
    }

    fn settle_group(&mut self, ids: &[String]) -> Result<(), StoreError> {
        let mut sides = Vec::new();
        for id in ids {
            if !self.load(id)? {
                continue;
            }
            let working = self.works.get(id).expect("just loaded");
            if !is_current(working.state.status) {
                continue;
            }
            sides.push(Side {
                id: id.clone(),
                trust: 0,
                time: settle_time(&working.state),
                valid_from: working.state.content.valid_from,
            });
        }
        for side in &mut sides {
            side.trust = self.trust(&side.id)?;
        }
        let Some(winner) = settle(&sides) else {
            return Ok(());
        };
        let side_evidence: Vec<String> = sides
            .iter()
            .map(|side| {
                format!(
                    "{}: trust {}, evidence time {}",
                    side.id,
                    side.trust,
                    side.time
                        .map_or_else(|| "unknown".to_string(), |time| time.to_string())
                )
            })
            .collect();
        let winner_id = sides[winner].id.clone();
        let Some(winner_time) = sides[winner].time else {
            return Ok(());
        };
        let winner_content = self.works[&winner_id].state.content.clone();
        if sides[winner].trust == 1 {
            self.works.get_mut(&winner_id).expect("loaded").state.status = Status::Confirmed;
        } else {
            self.works.get_mut(&winner_id).expect("loaded").state.status = Status::Unverified;
        }
        for (index, side) in sides.iter().enumerate() {
            if index == winner {
                continue;
            }
            let Some(loser) = self.works.get_mut(&side.id) else {
                continue;
            };
            if loser.state.status == Status::Archived {
                continue;
            }
            let until = loser_cut(&winner_content, winner_time, &loser.state.content);
            loser.state.status = Status::Outdated;
            loser.state.content.valid_until = Some(until);
            let mut evidence = vec![format!("winner {winner_id}")];
            evidence.extend(side_evidence.iter().cloned());
            loser.op(
                "superseded_by",
                "evidence for the other side is newer",
                evidence,
            );
        }
        let loser_ids: Vec<String> = sides
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != winner)
            .map(|(_, side)| side.id.clone())
            .collect();
        let winner = self.works.get_mut(&winner_id).expect("loaded");
        for loser in &loser_ids {
            let link = Link {
                link_type: SUPERSEDES.to_string(),
                target: loser.clone(),
            };
            if !winner.state.links.contains(&link) {
                winner.state.links.push(link);
            }
        }
        let mut evidence: Vec<String> = loser_ids
            .iter()
            .map(|loser| format!("loser {loser}"))
            .collect();
        evidence.extend(side_evidence);
        winner.op("settle", "this side's evidence is newer", evidence);

        Ok(())
    }

    fn expire(&mut self, cursor: &str, share: usize) -> Result<(String, bool), StoreError> {
        let cutoff = self.now.to_string();
        let mut statement = self.conn.prepare(
            "SELECT id FROM records
             WHERE status IN ('unverified', 'confirmed', 'conflict')
               AND valid_until IS NOT NULL AND valid_until < ?1
               AND id > ?2
               AND NOT EXISTS (SELECT 1 FROM consolidation_changes c
                               WHERE c.record_id = records.id AND c.reverted_at IS NOT NULL
                                 AND c.reverted_at > ?3)
             ORDER BY id LIMIT ?4",
        )?;
        let rows = statement.query_map(
            params![cutoff, cursor, self.frozen_cutoff(), share as i64],
            |row| row.get::<_, String>(0),
        )?;
        let ids: Vec<String> = rows.collect::<Result<_, _>>()?;
        let finished = ids.len() < share;
        for id in &ids {
            if !self.load(id)? {
                continue;
            }
            let working = self.works.get_mut(id).expect("loaded");
            if !is_current(working.state.status) {
                continue;
            }
            let until = working
                .state
                .content
                .valid_until
                .map(|until| until.to_string());
            working.state.status = Status::Outdated;
            working.op(
                "expire",
                "the record's validity window has passed",
                vec![
                    format!("valid_until <{cutoff}"),
                    format!("valid_until {}", until.unwrap_or_default()),
                ],
            );
        }
        let next = if finished {
            String::new()
        } else {
            ids.last().cloned().unwrap_or_default()
        };

        Ok((next, finished))
    }

    fn frozen_cutoff(&self) -> String {
        (self.now - SignedDuration::from_secs(self.unused_days.max(0) * 24 * 60 * 60)).to_string()
    }

    fn settle(&mut self, cursor: &str, share: usize) -> Result<(String, bool), StoreError> {
        // Frozen records are left out before the limit, so a run of them
        // cannot fill the scan and hold the cursor in place.
        let mut statement = self.conn.prepare(
            "SELECT r.id FROM records r
             WHERE r.status = 'conflict' AND r.id > ?1
               AND NOT EXISTS (SELECT 1 FROM consolidation_changes c
                               WHERE c.record_id = r.id AND c.reverted_at IS NOT NULL
                                 AND c.reverted_at > ?2)
             ORDER BY r.id LIMIT 1000",
        )?;
        let rows = statement.query_map(params![cursor, self.frozen_cutoff()], |row| {
            row.get::<_, String>(0)
        })?;
        let ids: Vec<String> = rows.collect::<Result<_, _>>()?;
        drop(statement);
        let mut visited: HashSet<String> = HashSet::new();
        let mut used = 0usize;
        let mut loaded_any = false;
        let mut deferred: Option<String> = None;
        let mut defer_cursor = String::new();
        for id in &ids {
            if visited.contains(id) {
                continue;
            }
            // Only the run's first loaded group may exceed the share; a later one is
            // explored only up to what is left of it, so at most one large
            // group is held in memory.
            let room = if loaded_any {
                Some(share.saturating_sub(used))
            } else {
                None
            };
            let Some(group) = self.group_of(id, room)? else {
                deferred = Some(id.clone());
                defer_cursor = ids
                    .iter()
                    .take_while(|seen| *seen != id)
                    .last()
                    .cloned()
                    .unwrap_or_default();
                break;
            };
            for member in &group {
                visited.insert(member.clone());
            }
            // A loaded group counts against the share even when it is not
            // settled here (its representative is behind the cursor).
            used += group.len();
            loaded_any = true;
            if self.representative(&group).as_ref() != Some(id) {
                continue;
            }
            self.settle_group(&group)?;
        }
        if deferred.is_some() {
            return Ok((defer_cursor, false));
        }
        // Every scanned id was examined: its group was settled, or it
        // belongs to a group whose representative was examined before.
        if ids.len() >= 1000 {
            return Ok((ids.last().cloned().unwrap_or_default(), false));
        }

        Ok((String::new(), true))
    }

    /// The current records linked to `id` by conflicts, or None once the
    /// group grows past `room`.
    fn group_of(
        &mut self,
        id: &str,
        room: Option<usize>,
    ) -> Result<Option<Vec<String>>, StoreError> {
        if room == Some(0) {
            return Ok(None);
        }
        self.load(id)?;
        let mut group = vec![id.to_string()];
        let mut queue = vec![id.to_string()];
        let mut seen: HashSet<String> = HashSet::from([id.to_string()]);
        while let Some(current) = queue.pop() {
            let mut statement = self.conn.prepare(
                "SELECT from_id FROM links WHERE to_id = ?1 AND link_type = 'conflicts_with'
                 UNION
                 SELECT to_id FROM links WHERE from_id = ?1 AND link_type = 'conflicts_with'",
            )?;
            let rows = statement.query_map([&current], |row| row.get::<_, String>(0))?;
            let neighbours: Vec<String> = rows.collect::<Result<_, _>>()?;
            drop(statement);
            for neighbour in neighbours {
                if !seen.insert(neighbour.clone()) {
                    continue;
                }
                // A group is current records only (D8): an archived or
                // outdated side neither joins nor links the group. A stored
                // side is checked before it is loaded, so old losers linked
                // to a group never fill the run's memory.
                if !self.works.contains_key(&neighbour) && !self.stored_current(&neighbour)? {
                    continue;
                }
                if !self.load(&neighbour)? || !is_current(self.works[&neighbour].state.status) {
                    continue;
                }
                group.push(neighbour.clone());
                queue.push(neighbour);
                if room.is_some_and(|room| group.len() > room) {
                    return Ok(None);
                }
            }
        }
        if room.is_some_and(|room| group.len() > room) {
            return Ok(None);
        }
        group.sort();

        Ok(Some(group))
    }

    fn representative(&self, group: &[String]) -> Option<String> {
        group
            .iter()
            .filter(|id| {
                self.works
                    .get(*id)
                    .is_some_and(|working| working.state.status == Status::Conflict)
            })
            .min()
            .cloned()
    }

    fn unused(&mut self, cursor: &str, share: usize) -> Result<(String, bool), StoreError> {
        let cutoff_timestamp =
            self.now - SignedDuration::from_secs(self.unused_days.max(0) * 24 * 60 * 60);
        let usage_since: String = self.conn.query_row(
            "SELECT usage_since FROM consolidation_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let usage_since = parse_time(&usage_since, "usage_since")?;
        if usage_since > cutoff_timestamp {
            return Ok((cursor.to_string(), true));
        }
        let mut statement = self.conn.prepare(
            "SELECT r.id, COALESCE(u.last_used_at, r.created_at), u.record_id IS NULL
             FROM records r LEFT JOIN record_usage u ON u.record_id = r.id
             WHERE r.status IN ('unverified', 'confirmed', 'conflict')
               AND (r.valid_until IS NULL OR r.valid_until >= ?1)
               AND COALESCE(u.last_used_at, r.created_at) <= ?1
               AND r.id > ?2
               AND NOT EXISTS (SELECT 1 FROM consolidation_changes c
                               WHERE c.record_id = r.id AND c.reverted_at IS NOT NULL
                                 AND c.reverted_at > ?3)
             ORDER BY r.id LIMIT ?4",
        )?;
        // The share counts examined records, changed or not (C4 bounded sweeps).
        let rows = statement.query_map(
            params![
                cutoff_timestamp.to_string(),
                cursor,
                self.frozen_cutoff(),
                share as i64
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )?;
        let entries: Vec<(String, String, bool)> = rows.collect::<Result<_, _>>()?;
        drop(statement);
        let mut last_examined = cursor.to_string();
        let exhausted = entries.len() < share;
        for (id, last_used, never) in &entries {
            last_examined = id.clone();
            if !self.load(id)? || self.has_ops(id) {
                continue;
            }
            if !is_current(self.works[id].state.status) {
                continue;
            }
            let working = self.works.get_mut(id).expect("loaded");
            working.state.status = Status::Archived;
            let used = if *never {
                format!("never used; created {last_used}")
            } else {
                format!("last used {last_used}")
            };
            working.op(
                "unused",
                "the record was not used for a long time",
                vec![used, format!("cutoff {cutoff_timestamp}")],
            );
        }
        if !exhausted {
            return Ok((last_examined, false));
        }

        Ok((String::new(), true))
    }

    fn superseded(&mut self, cursor: &str, share: usize) -> Result<(String, bool), StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT DISTINCT r.id FROM records r
             JOIN links l ON l.to_id = r.id AND l.link_type = 'supersedes'
             JOIN records f ON f.id = l.from_id
                AND f.status IN ('unverified', 'confirmed', 'conflict')
             WHERE r.status = 'outdated' AND r.id > ?1
             ORDER BY r.id LIMIT ?2",
        )?;
        // The share counts examined records, changed or not (C4 bounded sweeps).
        let rows =
            statement.query_map(params![cursor, share as i64], |row| row.get::<_, String>(0))?;
        let ids: Vec<String> = rows.collect::<Result<_, _>>()?;
        drop(statement);
        let mut last_examined = cursor.to_string();
        let exhausted = ids.len() < share;
        for id in &ids {
            last_examined = id.clone();
            if !self.load(id)? || self.has_ops(id) {
                continue;
            }
            if self.works[id].state.status != Status::Outdated {
                continue;
            }
            // The superseder must still be current after this run's earlier
            // steps, not only in the database.
            let mut froms = self.conn.prepare(
                "SELECT l.from_id FROM links l JOIN records f ON f.id = l.from_id
                 WHERE l.to_id = ?1 AND l.link_type = 'supersedes'
                   AND f.status IN ('unverified', 'confirmed', 'conflict')
                 ORDER BY l.from_id",
            )?;
            let superseders: Vec<String> = froms
                .query_map([id], |row| row.get::<_, String>(0))?
                .collect::<Result<_, _>>()?;
            drop(froms);
            let superseder = superseders.into_iter().find(|from| {
                self.works
                    .get(from)
                    .is_none_or(|working| is_current(working.state.status))
            });
            let Some(from) = superseder else {
                continue;
            };
            let working = self.works.get_mut(id).expect("loaded");
            working.state.status = Status::Archived;
            working.op(
                "superseded",
                "a current record supersedes this one",
                vec![format!("superseded by {from}")],
            );
        }
        if !exhausted {
            return Ok((last_examined, false));
        }

        Ok((String::new(), true))
    }
}

fn apply_run(
    conn: &Connection,
    row: &JobRow,
    progress: &mut ConsolidationProgress,
    now: Timestamp,
    sweep_budget: usize,
) -> Result<ApplyOutcome, StoreError> {
    // 1. Staleness. A proposal is stale when a record it names changed since the
    // model saw it, judged on content and status only (D6).
    let mut stale_ids: Vec<String> = Vec::new();
    let mut stale_proposals = Vec::new();
    for proposal in &progress.proposals {
        let mut stale = false;
        for base in &proposal.bases {
            match load_record(conn, &base.id, None)? {
                Some(record) if claim_key(&record.state) == base.key => {}
                _ => stale = true,
            }
        }
        if stale {
            for base in &proposal.bases {
                if !stale_ids.contains(&base.id) {
                    stale_ids.push(base.id.clone());
                }
            }
            stale_proposals.push(proposal.clone());
        }
    }
    let mut stale_answers = Vec::new();
    for answer in &progress.answers {
        match load_record(conn, &answer.base.id, None)? {
            Some(record) if claim_key(&record.state) == answer.base.key => {}
            _ => stale_answers.push(answer.clone()),
        }
    }

    if (!stale_proposals.is_empty() || !stale_answers.is_empty())
        && progress.recomputes < MAX_RECOMPUTES
    {
        progress.recomputes += 1;
        progress
            .proposals
            .retain(|proposal| !stale_proposals.contains(proposal));
        progress
            .answers
            .retain(|answer| !stale_answers.contains(answer));
        for id in stale_ids {
            progress.records.insert(progress.next_record, id);
        }
        for answer in &stale_answers {
            progress.next_answer = progress.next_answer.min(answer.query);
        }
        // Every query from the rewound cursor on is asked again, so its earlier
        // answer or gap goes: each query keeps one decision.
        let next_answer = progress.next_answer;
        progress.answers.retain(|answer| answer.query < next_answer);
        progress.gaps.retain(|index| *index < next_answer);
        write_progress(conn, row.id, progress)?;
        set_pending(conn, row, progress, "review", now)?;

        return Ok(ApplyOutcome::Recompute);
    }
    if !stale_proposals.is_empty() || !stale_answers.is_empty() {
        for proposal in &stale_proposals {
            for base in &proposal.bases {
                let message = format!("record {} changed during the run; not applied", base.id);
                if !progress.conflicts.contains(&message) {
                    progress.conflicts.push(message);
                }
            }
            progress.proposals.retain(|other| other != proposal);
        }
        for answer in &stale_answers {
            if !progress.gaps.contains(&answer.query) {
                progress.gaps.push(answer.query);
            }
            progress.answers.retain(|other| other != answer);
        }
    }

    let mut applier = Applier {
        conn,
        run: row.id,
        now,
        unused_days: progress.unused_days,
        works: BTreeMap::new(),
        created: Vec::new(),
        merged: BTreeMap::new(),
        notes: progress.notes.clone(),
        conflicts: progress.conflicts.clone(),
        gaps: progress.gaps.clone(),
        seq: 0,
        changes: 0,
        checks: 0,
        sweeps_unfinished: BTreeSet::new(),
    };
    let share = (sweep_budget / 4).max(1);

    // Deterministic sweeps run on heads inside this transaction (D6).
    let (expire_cursor, expire_done) = {
        let cursor: String = conn.query_row(
            "SELECT expire_after FROM consolidation_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let (cursor, done) = applier.expire(&cursor, share)?;
        if !done {
            applier.sweeps_unfinished.insert("expire".to_string());
        }
        (cursor, done)
    };
    let _ = expire_done;
    let (settle_cursor, settle_done) = {
        let cursor: String = conn.query_row(
            "SELECT settle_after FROM consolidation_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let (cursor, done) = applier.settle(&cursor, share)?;
        if !done {
            applier.sweeps_unfinished.insert("settle".to_string());
        }
        (cursor, done)
    };
    let _ = settle_done;

    // 5. Merges.
    for proposal in progress.proposals.clone() {
        let Op::Merge { records } = &proposal.op else {
            continue;
        };
        let mut states = Vec::new();
        let mut ok = true;
        for id in records {
            if !applier.load(id)? {
                ok = false;
                break;
            }
            if !is_current(applier.works[id].state.status) || applier.has_ops(id) {
                ok = false;
                break;
            }
            if applier.works[id].state.content.body.chars().count() > BODY_CUT {
                ok = false;
                break;
            }
            states.push(applier.works[id].state.clone());
        }
        let merged_already = records.iter().any(|id| {
            applier.merged.contains_key(id) || applier.merged.values().any(|value| value == id)
        });
        if !ok || merged_already || states.len() < 2 {
            applier.note(format!(
                "merge skipped: record {} is no longer unchanged and current",
                records.first().cloned().unwrap_or_default()
            ));
            continue;
        }
        let first = &states[0];
        let same = states.iter().skip(1).all(|state| {
            state.content.kind == first.content.kind
                && state.content.scope == first.content.scope
                && state.content.valid_from == first.content.valid_from
                && state.content.valid_until == first.content.valid_until
        });
        if !same {
            applier.note("merge skipped: records differ in kind, scope or window".to_string());
            continue;
        }
        let mut sides = Vec::new();
        for id in records {
            let trust = applier.trust(id)?;
            let Some(record) = applier.head_record(id) else {
                sides.clear();
                break;
            };
            sides.push((record, trust));
        }
        if sides.len() < 2 {
            continue;
        }
        let side_refs: Vec<(&StoredRecord, u8)> = sides
            .iter()
            .map(|(record, trust)| (record, *trust))
            .collect();
        let winner = survivor(&side_refs);
        let survivor_id = records[winner].clone();
        let duplicates: Vec<&RecordState> = records
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != winner)
            .filter_map(|(_, id)| applier.works.get(id).map(|working| &working.state))
            .collect();
        let (merged, notes) = merge_into(&applier.works[&survivor_id].state, &duplicates);
        for note in notes {
            applier.note(note);
        }
        if merged.content.clone().normalize().is_err() {
            applier.note("merge skipped: the merged record does not normalize".to_string());
            continue;
        }
        let duplicate_ids: Vec<String> = records
            .iter()
            .filter(|id| **id != survivor_id)
            .cloned()
            .collect();
        let reason = proposal.reason.clone();
        applier.works.get_mut(&survivor_id).expect("loaded").state = merged;
        applier.works.get_mut(&survivor_id).expect("loaded").op(
            "merge",
            &reason,
            duplicate_ids.clone(),
        );
        for duplicate in &duplicate_ids {
            if let Some(working) = applier.works.get_mut(duplicate) {
                working.state.status = Status::Archived;
                let link = Link {
                    link_type: MERGED_INTO.to_string(),
                    target: survivor_id.clone(),
                };
                if !working.state.links.contains(&link) {
                    working.state.links.push(link);
                }
                working.op(
                    "merged_into",
                    &reason,
                    vec![format!("survivor {survivor_id}")],
                );
            }
            applier
                .merged
                .insert(duplicate.clone(), survivor_id.clone());
        }
    }

    // 6. Contradictions.
    for proposal in progress.proposals.clone() {
        let Op::Contradiction { a, b } = &proposal.op else {
            continue;
        };
        if !applier.load(a)? || !applier.load(b)? {
            continue;
        }
        let touched = applier.has_ops(a) || applier.has_ops(b);
        let current =
            is_current(applier.works[a].state.status) && is_current(applier.works[b].state.status);
        let linked = applier.works[a].state.links.iter().any(|link| {
            link.target == *b && matches!(link.link_type.as_str(), CONFLICTS_WITH | SUPERSEDES)
        }) || applier.works[b].state.links.iter().any(|link| {
            link.target == *a && matches!(link.link_type.as_str(), CONFLICTS_WITH | SUPERSEDES)
        });
        if touched || !current || linked {
            applier.note(format!(
                "contradiction of {a} and {b} skipped: record changed"
            ));

            continue;
        }
        let ids = [a.clone(), b.clone()];
        let before = applier.works.clone();
        applier.settle_group(&ids)?;
        if applier.works[a].state == before[a].state && applier.works[b].state == before[b].state {
            for id in &ids {
                applier.works.get_mut(id).expect("loaded").state.status = Status::Conflict;
            }
            let link = Link {
                link_type: CONFLICTS_WITH.to_string(),
                target: b.clone(),
            };
            let a_work = applier.works.get_mut(a).expect("loaded");
            if !a_work.state.links.contains(&link) {
                a_work.state.links.push(link);
            }
            for id in &ids {
                applier.works.get_mut(id).expect("loaded").op(
                    "contradiction",
                    &proposal.reason,
                    vec![format!("conflict {} and {}", a, b)],
                );
            }
        }
    }

    // 7. Durable records.
    for proposal in &progress.proposals {
        let Op::Durable { from, content } = &proposal.op else {
            continue;
        };
        let mut sources = Vec::new();
        let mut quote_count = 0usize;
        let mut cited = Vec::new();
        let mut ok = true;
        for id in from {
            if !applier.load(id)? || !is_current(applier.works[id].state.status) {
                ok = false;
                break;
            }
            let working = &applier.works[id];
            if working.state.content.scope != content.scope {
                ok = false;
                break;
            }
            if working.state.content.same_claim(content) {
                ok = false;
                break;
            }
            for source in &working.state.sources {
                if let Source::Session { quotes, .. } = source {
                    quote_count += quotes.len();
                }
            }
            cited.push(id.clone());
        }
        if !ok || cited.is_empty() || quote_count == 0 {
            applier.note(
                "durable record skipped: its cited records changed or lack quotes".to_string(),
            );
            continue;
        }
        let mut earlier = false;
        for created in &applier.created {
            if let Some(record) = load_record(conn, &created.id, None)?
                && record.state.content.same_claim(content)
            {
                earlier = true;
            }
        }
        if earlier {
            applier.note(
                "durable record skipped: an earlier record states the same claim".to_string(),
            );
            continue;
        }
        for id in &cited {
            for source in &applier.works[id].state.sources {
                if let Source::Session { .. } = source
                    && !sources.contains(source)
                {
                    sources.push(source.clone());
                }
            }
        }
        let state = RecordState {
            content: content.clone(),
            status: Status::Unverified,
            sources,
            links: cited
                .iter()
                .map(|id| Link {
                    link_type: DERIVED_FROM.to_string(),
                    target: id.clone(),
                })
                .collect(),
        };
        let Some(existing) = find_same_claim(conn, content)? else {
            let change = Change {
                action: Action::Consolidate,
                device: None,
                restored_from: None,
            };
            let id = create_record_tx(conn, state, &change, now)?;
            let ops = vec![Operation {
                op: "durable".to_string(),
                reason: proposal.reason.clone(),
                evidence: vec![
                    format!("cited {}", cited.join(", ")),
                    format!("{quote_count} quotes"),
                ],
            }];
            applier.created.push(Created { id, ops });
            continue;
        };
        let _ = existing;
        applier.note("durable record skipped: a record already states the same claim".to_string());
    }

    // 8. Trivial records.
    for proposal in &progress.proposals {
        let Op::Trivial { record } = &proposal.op else {
            continue;
        };
        if !applier.load(record)? {
            continue;
        }
        if applier.has_ops(record) {
            continue;
        }
        let working = applier.works.get_mut(record).expect("loaded");
        if !is_current(working.state.status) {
            continue;
        }
        if working.state.content.body.chars().count() > BODY_CUT {
            applier.note(format!(
                "trivial on {record} skipped: the model saw only part of it"
            ));
            continue;
        }
        working.state.status = Status::Archived;
        let evidence = vec![
            format!("review proposal for {record}"),
            format!("status {}", working.original.status.as_str()),
        ];
        working.op("trivial", &proposal.reason, evidence);
    }

    // 9. Aliases from answered zero-result queries.
    for answer in &progress.answers {
        let mut target = answer.base.id.clone();
        let mut evidence = vec![
            format!("query {:?}", progress.queries[answer.query].text),
            format!("asked at {}", progress.queries[answer.query].at),
        ];
        if let Some(survivor) = applier.merged.get(&target) {
            evidence.push(format!("via merge of {target}"));
            target = survivor.clone();
        }
        if !applier.load(&target)? {
            applier.gaps.push(answer.query);
            applier.note(format!(
                "query {:?} became a gap: its record is gone",
                progress.queries[answer.query].text
            ));
            continue;
        }
        let working = applier.works.get(&target).expect("loaded");
        if !is_current(working.state.status) {
            applier.gaps.push(answer.query);
            applier.note(format!(
                "query {:?} became a gap: its record is no longer current",
                progress.queries[answer.query].text
            ));
            continue;
        }
        let query = &progress.queries[answer.query];
        let alias = query.text.trim();
        let valid = !alias.is_empty()
            && alias.chars().count() <= 200
            && !alias.contains('\n')
            && !alias.contains('\r');
        if !valid {
            continue;
        }
        let key = normalize_key(alias);
        let working = applier.works.get_mut(&target).expect("loaded");
        let title_key = normalize_key(&working.state.content.title);
        let exists = key == title_key
            || working
                .state
                .content
                .aliases
                .iter()
                .any(|existing| normalize_key(existing) == key);
        if exists || working.state.content.aliases.len() >= 50 {
            continue;
        }
        working.state.content.aliases.push(alias.to_string());
        working.op("alias", &answer.reason, evidence);
    }

    // Every query without an answer is a gap, so the watermark never passes
    // a query that was not answered (one the model skipped, or one that did
    // not fit a batch).
    let answered: HashSet<usize> = progress.answers.iter().map(|answer| answer.query).collect();
    for index in 0..progress.queries.len() {
        if !answered.contains(&index) && !applier.gaps.contains(&index) {
            applier.gaps.push(index);
        }
    }

    // 10. Usage clock.
    let generation: i64 = conn.query_row(
        "SELECT generation FROM usage_state WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let (state_generation, usage_since): (i64, String) = conn.query_row(
        "SELECT usage_generation, usage_since FROM consolidation_state WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let usage_since_reset = if generation != state_generation {
        conn.execute(
            "UPDATE consolidation_state SET usage_generation = ?1, usage_since = ?2 WHERE id = 1",
            params![generation, now.to_string()],
        )?;
        Some(now)
    } else {
        parse_time(&usage_since, "usage_since").ok()
    };

    // 11. Unused sweep.
    let (unused_cursor, unused_done) = {
        let cursor: String = conn.query_row(
            "SELECT unused_after FROM consolidation_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let (cursor, done) = applier.unused(&cursor, share)?;
        if !done {
            applier.sweeps_unfinished.insert("unused".to_string());
        }
        (cursor, done)
    };
    let _ = unused_done;
    let _ = usage_since_reset;

    // 12. Superseded sweep.
    let (superseded_cursor, superseded_done) = {
        let cursor: String = conn.query_row(
            "SELECT superseded_after FROM consolidation_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let (cursor, done) = applier.superseded(&cursor, share)?;
        if !done {
            applier.sweeps_unfinished.insert("superseded".to_string());
        }
        (cursor, done)
    };
    let _ = superseded_done;

    // 13. Write every changed working copy and the changes log.
    for (id, working) in &applier.works {
        if !working.changed() {
            continue;
        }
        let from_fingerprint = state_fingerprint(&working.original);
        let written = write_version_tx(
            conn,
            id,
            working.head_version,
            working.state.clone(),
            &Change {
                action: Action::Consolidate,
                device: None,
                restored_from: None,
            },
            now,
        )?;
        if !written {
            continue;
        }
        // The write normalizes the state (whole-second times, trimmed text),
        // so the revert guard compares against what was stored.
        let to_fingerprint = written_fingerprint(conn, id)?;
        applier.seq += 1;
        applier.changes += 1;
        let operations = serde_json::to_string(&working.ops)
            .map_err(|error| StoreError::Data(format!("cannot serialize operations: {error}")))?;
        conn.execute(
            "INSERT INTO consolidation_changes
             (run_job, seq, record_id, from_version, from_fingerprint, to_version, to_fingerprint,
              operations, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                applier.run,
                applier.seq,
                id,
                working.head_version,
                from_fingerprint,
                working.head_version + 1,
                to_fingerprint,
                operations,
                now.to_string()
            ],
        )?;
    }
    for created in &applier.created {
        applier.seq += 1;
        applier.changes += 1;
        let operations = serde_json::to_string(&created.ops)
            .map_err(|error| StoreError::Data(format!("cannot serialize operations: {error}")))?;
        let head = load_record(conn, &created.id, None)?
            .ok_or_else(|| StoreError::Data("created record vanished".to_string()))?;
        conn.execute(
            "INSERT INTO consolidation_changes
             (run_job, seq, record_id, from_version, from_fingerprint, to_version, to_fingerprint,
              operations, created_at)
             VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5, ?6, ?7)",
            params![
                applier.run,
                applier.seq,
                created.id,
                head.version,
                state_fingerprint(&head.state),
                operations,
                now.to_string()
            ],
        )?;
    }

    // Queue repository checks for accepted proposals.
    for proposal in &progress.proposals {
        let Op::Check {
            record,
            terms,
            paths,
        } = &proposal.op
        else {
            continue;
        };
        let Some(head) = load_record(conn, record, None)? else {
            continue;
        };
        if !is_current(head.state.status) {
            applier.note(format!(
                "check on {record} skipped: the record is not current"
            ));
            continue;
        }
        if crate::store::repo_checks::enqueue_check(
            conn,
            applier.run,
            &head,
            terms,
            paths,
            &proposal.reason,
            now,
        )?
        .is_some()
        {
            applier.checks += 1;
        } else {
            applier.note(format!(
                "check on {record} skipped: a check is already open"
            ));
        }
    }

    // 14. Consume the inputs, write the report and finish the run.
    for input in &progress.inputs {
        conn.execute(
            "INSERT OR IGNORE INTO consolidation_inputs (extraction_job, run_job) VALUES (?1, ?2)",
            params![input, applier.run],
        )?;
    }
    let gaps: Vec<crate::api::GapView> = {
        let mut seen = HashSet::new();
        let mut gaps = Vec::new();
        for index in &applier.gaps {
            if !seen.insert(*index) {
                continue;
            }
            let Some(query) = progress.queries.get(*index) else {
                continue;
            };
            gaps.push(crate::api::GapView {
                query: query.text.clone(),
                repo: query.repo.clone(),
                all_repos: query.all_repos,
                count: query.count,
                last_at: query.at,
            });
        }
        gaps
    };
    let report = StoredReport {
        inputs: InputCounts {
            jobs: progress.inputs.len() as i64,
            sessions: progress.sessions.len() as i64,
            records: progress.records.len() as i64,
            jobs_left: progress.left.jobs,
            queries: progress.queries.len() as i64,
            queries_left: progress.left.queries,
        },
        sweeps_unfinished: applier.sweeps_unfinished.iter().cloned().collect(),
        gaps,
        conflicts: applier.conflicts.clone(),
        notes: applier.notes.clone(),
        invalid: progress.invalid,
    };
    progress.gaps = applier.gaps.clone();
    let report_text = serde_json::to_string(&report)
        .map_err(|error| StoreError::Data(format!("cannot serialize the report: {error}")))?;
    conn.execute(
        "UPDATE consolidation_runs SET report = ?2, applied_at = ?3, queries_from = ?4,
         queries_to = ?5 WHERE job_id = ?1",
        params![
            applier.run,
            report_text,
            now.to_string(),
            progress.queries_from,
            progress.queries_to
        ],
    )?;
    conn.execute(
        "UPDATE consolidation_state SET expire_after = ?1, settle_after = ?2,
         unused_after = ?3, superseded_after = ?4 WHERE id = 1",
        params![
            expire_cursor,
            settle_cursor,
            unused_cursor,
            superseded_cursor
        ],
    )?;

    let progress_text = serde_json::to_string(&progress)
        .map_err(|error| StoreError::Data(format!("cannot serialize progress: {error}")))?;
    let stats = json!({
        "changes": applier.changes,
        "gaps": report.gaps.len() as i64,
        "checks": applier.checks,
        "conflicts": report.conflicts.len() as i64,
        "invalid": report.invalid,
        "sweeps_unfinished": report.sweeps_unfinished.len() as i64,
    });
    let stats_text = serde_json::to_string(&stats)
        .map_err(|error| StoreError::Data(format!("cannot serialize stats: {error}")))?;
    conn.execute(
        "UPDATE jobs SET state = 'done', progress = ?2, stats = ?3, failures = 0,
         lease = NULL, lease_expires_at = NULL, finished_at = ?4, updated_at = ?4
         WHERE id = ?1",
        params![applier.run, progress_text, stats_text, now.to_string()],
    )?;
    // A run reviews at most `MAX_RUN_RECORDS`: when it had to leave inputs, the
    // next run starts now rather than at the next scheduled slot, or a large
    // extraction would take weeks of nightly runs to review. A run that bound
    // nothing does not chain, so leftovers that never fit cannot loop.
    let reviewed = !progress.inputs.is_empty() || !progress.records.is_empty();
    if reviewed && (progress.left.jobs > 0 || progress.left.queries > 0) {
        let trigger: String = conn.query_row(
            "SELECT trigger FROM consolidation_runs WHERE job_id = ?1",
            [applier.run],
            |row| row.get(0),
        )?;
        insert_run(conn, &trigger, progress.unused_days, now)?;
    }

    Ok(ApplyOutcome::Applied)
}

fn find_same_claim(
    conn: &Connection,
    content: &crate::model::RecordContent,
) -> Result<Option<String>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id FROM records WHERE title = ?1 AND kind = ?2 AND scope = ?3
         AND status IN ('unverified', 'confirmed', 'conflict') LIMIT 64",
    )?;
    let rows = statement.query_map(params![content.title, content.kind, content.scope], |row| {
        row.get::<_, String>(0)
    })?;
    for row in rows {
        let id = row?;
        if let Some(record) = load_record(conn, &id, None)?
            && record.state.content.same_claim(content)
        {
            return Ok(Some(id));
        }
    }

    Ok(None)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RevertOutcome {
    /// (change seq, record, new head version)
    pub reverted: Vec<(i64, String, i64)>,
    /// (change seq, record, reason)
    pub refused: Vec<(i64, String, String)>,
}

struct ChangeRow {
    seq: i64,
    record: String,
    from_version: Option<i64>,
    from_fingerprint: Option<String>,
    to_fingerprint: String,
    reverted_at: Option<String>,
}

fn change_rows_of(conn: &Connection, run: i64) -> Result<Vec<ChangeRow>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT seq, record_id, from_version, from_fingerprint, to_fingerprint, reverted_at
         FROM consolidation_changes WHERE run_job = ?1 ORDER BY seq",
    )?;
    let rows = statement.query_map([run], |row| {
        Ok(ChangeRow {
            seq: row.get(0)?,
            record: row.get(1)?,
            from_version: row.get(2)?,
            from_fingerprint: row.get(3)?,
            to_fingerprint: row.get(4)?,
            reverted_at: row.get(5)?,
        })
    })?;

    rows.collect::<Result<_, _>>().map_err(StoreError::from)
}

impl Store {
    /// Why each unreverted change of a run cannot be reverted alone now, by
    /// the same guards `revert_consolidation` applies; a change missing from
    /// the map can be reverted.
    pub fn consolidation_revert_blocks(
        &self,
        run: i64,
    ) -> Result<BTreeMap<i64, String>, StoreError> {
        let rows = change_rows_of(&self.conn, run)?;
        let mut blocks = BTreeMap::new();
        for row in rows.iter().filter(|row| row.reverted_at.is_none()) {
            if let Some(later) = rows.iter().find(|other| {
                other.record == row.record && other.seq > row.seq && other.reverted_at.is_none()
            }) {
                blocks.insert(row.seq, format!("revert change {} first", later.seq));
                continue;
            }
            match load_record(&self.conn, &row.record, None)? {
                None => {
                    blocks.insert(row.seq, "record no longer exists".to_string());
                }
                Some(head) if state_fingerprint(&head.state) != row.to_fingerprint => {
                    blocks.insert(row.seq, "changed since the run".to_string());
                }
                Some(_) => {}
            }
        }

        Ok(blocks)
    }
}

impl Store {
    pub fn revert_consolidation(
        &mut self,
        run: i64,
        change: Option<i64>,
        device: &str,
        now: Timestamp,
    ) -> Result<RevertOutcome, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM consolidation_runs WHERE job_id = ?1)",
            [run],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(StoreError::NotFound(format!("no consolidation run {run}")));
        }
        let all = change_rows_of(&transaction, run)?;
        let mut outcome = RevertOutcome::default();

        let mut selected: Vec<&ChangeRow> = Vec::new();
        if let Some(seq) = change {
            let Some(row) = all.iter().find(|row| row.seq == seq) else {
                return Err(StoreError::NotFound(format!(
                    "no change {seq} in consolidation run {run}"
                )));
            };
            if row.reverted_at.is_some() {
                return Err(StoreError::Invalid(format!(
                    "change {seq} is already reverted"
                )));
            }
            if let Some(later) = all.iter().find(|other| {
                other.record == row.record && other.seq > row.seq && other.reverted_at.is_none()
            }) {
                return Err(StoreError::Invalid(format!(
                    "revert change {} first",
                    later.seq
                )));
            }
            selected.push(row);
        } else {
            selected.extend(all.iter().filter(|row| row.reverted_at.is_none()));
        }

        if change.is_none() && selected.is_empty() && !all.is_empty() {
            for row in &all {
                outcome.refused.push((
                    row.seq,
                    row.record.clone(),
                    format!("change {} is already reverted", row.seq),
                ));
            }
        }
        let mut by_record: BTreeMap<String, Vec<&ChangeRow>> = BTreeMap::new();
        for row in selected {
            by_record.entry(row.record.clone()).or_default().push(row);
        }
        // A per-change revert cancels checks only for a record it actually
        // restored; a refused revert must leave its checks open.
        let mut reverted_records: Vec<String> = Vec::new();

        for (record, rows) in &by_record {
            let mut rows = rows.clone();
            rows.sort_by_key(|row| row.seq);
            let last = rows.last().expect("a group has changes");
            let Some(head) = load_record(&transaction, record, None)? else {
                for row in &rows {
                    outcome.refused.push((
                        row.seq,
                        record.clone(),
                        "record no longer exists".to_string(),
                    ));
                }
                continue;
            };
            if state_fingerprint(&head.state) != last.to_fingerprint {
                for row in &rows {
                    outcome.refused.push((
                        row.seq,
                        record.clone(),
                        format!(
                            "{record} changed since the run (now version {}); use ck restore",
                            head.version
                        ),
                    ));
                }
                continue;
            }

            let mut first = rows.len() - 1;
            while first > 0
                && rows[first].from_fingerprint.as_deref()
                    == Some(rows[first - 1].to_fingerprint.as_str())
            {
                first -= 1;
            }
            for row in &rows[..first] {
                let version = rows[first].from_version.unwrap_or_default();
                outcome.refused.push((
                    row.seq,
                    record.clone(),
                    format!(
                        "version {version} was written between change {} and change {}; use ck restore",
                        row.seq, rows[first].seq
                    ),
                ));
            }
            let tail = &rows[first..];
            let base = tail[0];
            let restore = match base.from_version {
                Some(version) => {
                    let Some(previous) = load_record(&transaction, record, Some(version))? else {
                        outcome.refused.push((
                            base.seq,
                            record.clone(),
                            format!("version {version} of {record} was replaced"),
                        ));
                        continue;
                    };
                    let previous_fingerprint = state_fingerprint(&previous.state);
                    if base.from_fingerprint.as_deref() != Some(previous_fingerprint.as_str()) {
                        outcome.refused.push((
                            base.seq,
                            record.clone(),
                            format!("version {version} of {record} was replaced"),
                        ));
                        continue;
                    }
                    previous.state
                }
                None => {
                    let mut state = head.state.clone();
                    state.status = Status::Archived;
                    state
                }
            };
            let head_version = head.version;
            let written = write_version_tx(
                &transaction,
                record,
                head_version,
                restore,
                &Change {
                    action: Action::Revert,
                    device: Some(device.to_string()),
                    restored_from: base.from_version,
                },
                now,
            )?;
            if !written {
                outcome.refused.push((
                    base.seq,
                    record.clone(),
                    format!("{record} is already in the reverted state; use ck restore"),
                ));
                continue;
            }
            let new_version = head_version + 1;
            for row in tail {
                transaction.execute(
                    "UPDATE consolidation_changes SET reverted_at = ?3, reverted_version = ?4,
                     reverted_by = ?5 WHERE run_job = ?1 AND seq = ?2",
                    params![run, row.seq, now.to_string(), new_version, device],
                )?;
                outcome
                    .reverted
                    .push((row.seq, record.clone(), new_version));
            }
            reverted_records.push(record.clone());
        }

        // Open checks that this run queued for a reverted record are cancelled,
        // so a worker still holding one gets `lease_lost` (D16).
        if change.is_none() {
            transaction.execute(
                "UPDATE jobs SET state = 'done', lease = NULL, lease_expires_at = NULL,
                 worker = NULL, finished_at = ?1, updated_at = ?1,
                 stats = json_object('run', ?2, 'outcome', 'cancelled')
                 WHERE job_type = 'repo_check' AND state <> 'done'
                   AND json_extract(progress, '$.run') = ?2",
                params![now.to_string(), run],
            )?;
        } else {
            for record in &reverted_records {
                transaction.execute(
                    "UPDATE jobs SET state = 'done', lease = NULL, lease_expires_at = NULL,
                     worker = NULL, finished_at = ?2, updated_at = ?2,
                     stats = json_object('run', ?3, 'outcome', 'cancelled')
                     WHERE job_type = 'repo_check' AND state <> 'done' AND record_id = ?1
                       AND json_extract(progress, '$.run') = ?3",
                    params![record, now.to_string(), run],
                )?;
            }
        }

        transaction.commit()?;

        Ok(outcome)
    }
}

/// The fingerprint of the head version just written for `id`.
pub(crate) fn written_fingerprint(conn: &Connection, id: &str) -> Result<String, StoreError> {
    let head = load_record(conn, id, None)?
        .ok_or_else(|| StoreError::Data(format!("record {id} vanished after its write")))?;

    Ok(state_fingerprint(&head.state))
}

fn rewind_batch(progress: &mut ConsolidationProgress, batch: &Batch) {
    match batch.kind {
        BatchKind::Review => {
            progress.next_record = batch.start_record;
        }
        BatchKind::Answer => {
            if let Some(index) = batch
                .items
                .iter()
                .filter_map(|item| match item.input {
                    ItemInput::Query(index) => Some(index),
                    ItemInput::Record(_) => None,
                })
                .min()
            {
                progress.next_answer = progress.next_answer.min(index);
            }
        }
        BatchKind::Expand => {}
    }
}

fn batch_queries(batch: &Batch) -> impl Iterator<Item = usize> + '_ {
    batch_items_queries(&batch.items)
}

fn batch_items_queries(
    items: &[crate::consolidate::BatchItem],
) -> impl Iterator<Item = usize> + '_ {
    items.iter().filter_map(|item| match item.input {
        ItemInput::Query(index) => Some(index),
        ItemInput::Record(_) => None,
    })
}

pub(crate) fn submit_consolidation(
    conn: &Connection,
    row: &mut JobRow,
    output: &str,
    _settings: &JobSettings,
    now: Timestamp,
) -> Result<crate::api::StepOutcome, StoreError> {
    if output.len() > MAX_STEP_OUTPUT {
        return set_failed(conn, row, "model output is larger than 1 MiB", now);
    }
    let mut progress = progress_of(row)?;
    let Some(batch) = progress.batch.clone() else {
        return set_failed(conn, row, "consolidation step has no batch", now);
    };

    let mut records = BTreeMap::new();
    for base in batch.handles.values() {
        if let Some(record) = load_record(conn, &base.id, None)? {
            records.insert(base.id.clone(), record);
        }
    }

    // A record that changed after its batch was packed is judged by D6 now,
    // before validation against its new head can drop a proposal as invalid.
    let changed: BTreeSet<String> = if batch.kind == BatchKind::Review {
        batch
            .handles
            .values()
            .filter(|base| {
                records
                    .get(&base.id)
                    .is_none_or(|record| claim_key(&record.state) != base.key)
            })
            .map(|base| base.id.clone())
            .collect()
    } else {
        BTreeSet::new()
    };

    let parsed: Result<(), String> = match batch.kind {
        BatchKind::Review => parse_review(output, &batch, &records).map(|(proposals, invalid)| {
            for note in &invalid {
                progress.note(note.clone());
            }
            progress.invalid += invalid.len() as i64;
            for proposal in proposals {
                if proposal.bases.iter().any(|base| changed.contains(&base.id)) {
                    continue;
                }
                if progress.proposals.len() < MAX_PROPOSALS {
                    progress.proposals.push(proposal);
                } else {
                    progress.invalid += 1;
                }
            }
        }),
        BatchKind::Expand => parse_expand(output, &batch).map(|answers| {
            for (index, searches) in answers {
                if let Some(query) = progress.queries.get_mut(index)
                    && query.phrasings.is_empty()
                {
                    query.phrasings = searches;
                }
            }
            // Past this batch only: a query the model gave no searches is not
            // asked again, and later queries get their own batch.
            if let Some(last) = batch_queries(&batch).max() {
                progress.next_expand = progress.next_expand.max(last + 1);
            }
        }),
        BatchKind::Answer => parse_answer(output, &batch).map(|answers| {
            for (index, base, reason) in answers {
                match base {
                    Some(base) => progress.answers.push(Answer {
                        query: index,
                        base,
                        reason,
                    }),
                    None => {
                        if !progress.gaps.contains(&index) {
                            progress.gaps.push(index);
                        }
                    }
                }
            }
        }),
    };

    if parsed.is_err() {
        progress.redos += 1;
        if progress.redos > MAX_REDOS {
            write_progress(conn, row.id, &progress)?;
            return set_failed(
                conn,
                row,
                "the consolidation answer is not a JSON object",
                now,
            );
        }
        rewind_batch(&mut progress, &batch);
        progress.batch = None;
        write_progress(conn, row.id, &progress)?;
        let step = row.step.clone();
        set_pending(conn, row, &progress, &step, now)?;
        row.state = JobState::Pending;

        return Ok(crate::api::StepOutcome {
            job: row.id,
            state: JobState::Pending,
            step,
            message: "the answer could not be parsed; asking again".to_string(),
        });
    }

    progress.redos = 0;
    progress.batch = None;
    if !changed.is_empty() {
        if progress.recomputes < MAX_RECOMPUTES {
            progress.recomputes += 1;
            for item in &batch.items {
                let touched = item.handles.iter().any(|handle| {
                    batch
                        .handles
                        .get(handle)
                        .is_some_and(|base| changed.contains(&base.id))
                });
                if let (true, ItemInput::Record(id)) = (touched, &item.input) {
                    progress.records.push(id.clone());
                }
            }
        } else {
            for id in &changed {
                let message = format!("record {id} changed during the run; not applied");
                if !progress.conflicts.contains(&message) {
                    progress.conflicts.push(message);
                }
            }
        }
    }

    if progress.next_record < progress.records.len() {
        write_progress(conn, row.id, &progress)?;
        set_pending(conn, row, &progress, "review", now)?;
        row.state = JobState::Pending;

        return Ok(crate::api::StepOutcome {
            job: row.id,
            state: JobState::Pending,
            step: "review".to_string(),
            message: "reviewing more records".to_string(),
        });
    }
    if progress.queries[progress.next_expand..]
        .iter()
        .any(|query| query.phrasings.is_empty())
    {
        write_progress(conn, row.id, &progress)?;
        set_pending(conn, row, &progress, "expand", now)?;
        row.state = JobState::Pending;

        return Ok(crate::api::StepOutcome {
            job: row.id,
            state: JobState::Pending,
            step: "expand".to_string(),
            message: "expanding the remaining queries".to_string(),
        });
    }
    if progress.next_answer < progress.queries.len() {
        write_progress(conn, row.id, &progress)?;
        set_pending(conn, row, &progress, "answer", now)?;
        row.state = JobState::Pending;

        return Ok(crate::api::StepOutcome {
            job: row.id,
            state: JobState::Pending,
            step: "answer".to_string(),
            message: "answering the remaining queries".to_string(),
        });
    }

    match apply_with_savepoint(conn, row, &mut progress, now, MAX_SWEEP_RECORDS)? {
        ApplyOutcome::Applied => {
            let (state, stats, error): (String, Option<String>, Option<String>) = conn.query_row(
                "SELECT state, stats, last_error FROM jobs WHERE id = ?1",
                [row.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            if state != "done" {
                row.state = JobState::Failed;

                return Ok(crate::api::StepOutcome {
                    job: row.id,
                    state: JobState::Failed,
                    step: row.step.clone(),
                    message: format!("failed: {}", error.unwrap_or_default()),
                });
            }
            let stats: Value = stats
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Value::Null);
            row.state = JobState::Done;

            Ok(crate::api::StepOutcome {
                job: row.id,
                state: JobState::Done,
                step: row.step.clone(),
                message: format!(
                    "consolidation run {}: {} changes, {} gaps, {} checks queued",
                    row.id,
                    stats["changes"].as_i64().unwrap_or(0),
                    stats["gaps"].as_i64().unwrap_or(0),
                    stats["checks"].as_i64().unwrap_or(0)
                ),
            })
        }
        ApplyOutcome::Recompute => {
            let step = if progress.next_answer < progress.queries.len() {
                "answer"
            } else {
                "review"
            };
            write_progress(conn, row.id, &progress)?;
            set_pending(conn, row, &progress, step, now)?;
            row.state = JobState::Pending;

            Ok(crate::api::StepOutcome {
                job: row.id,
                state: JobState::Pending,
                step: step.to_string(),
                message: "a record changed during the run; reviewing again".to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests;
