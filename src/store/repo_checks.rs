//! Repository check jobs: a gather step on a client with the checkout, and a
//! verify step on any provider worker (C5).

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{ClaimedStep, JobState, ProviderOffer, StepOutcome};
use crate::checks::{Evidence, GATHER_PROVIDER, RepoCheckSpec};
use crate::config::JobSettings;
use crate::consolidate::answer::{VerdictResult, check_quotes, parse_verify};
use crate::consolidate::prompt::{VERIFY_SYSTEM, verify_prompt};
use crate::consolidate::rules::contradicted_status;
use crate::correct::state_fingerprint;
use crate::extract::MAX_STEP_OUTPUT;
use crate::ids;
use crate::model::{Action, Change, RecordContent, Source};
use crate::store::consolidation::is_current;
use crate::store::jobs::{
    ClaimAttempt, JOB_COLUMNS, JobRow, job_row, provider_for, set_failed, set_pending,
};
use crate::store::records::{load_record, write_version_tx};
use crate::store::{StoreError, StoredRecord};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoCheckProgress {
    pub run: i64,
    pub record: String,
    pub repo: String,
    pub terms: Vec<String>,
    pub paths: Vec<String>,
    pub reason: String,
    pub base_content: RecordContent,
    pub evidence: Option<Evidence>,
}

pub(crate) fn enqueue_check(
    conn: &Connection,
    run: i64,
    record: &StoredRecord,
    terms: &[String],
    paths: &[String],
    reason: &str,
    now: Timestamp,
) -> Result<Option<i64>, StoreError> {
    let open: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM jobs
                        WHERE job_type = 'repo_check' AND state <> 'done' AND record_id = ?1)",
        [&record.id],
        |row| row.get(0),
    )?;
    if open {
        return Ok(None);
    }
    let progress = RepoCheckProgress {
        run,
        record: record.id.clone(),
        repo: record.state.content.scope.clone(),
        terms: terms.to_vec(),
        paths: paths.to_vec(),
        reason: reason.to_string(),
        base_content: record.state.content.clone(),
        evidence: None,
    };
    let text = serde_json::to_string(&progress)
        .map_err(|error| StoreError::Data(format!("cannot serialize check progress: {error}")))?;
    conn.execute(
        "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at, record_id)
         VALUES ('repo_check', 'pending', ?1, 'gather', ?2, ?1, ?1, ?3)",
        params![now.to_string(), text, record.id],
    )?;

    Ok(Some(conn.last_insert_rowid()))
}

fn progress_of(row: &JobRow) -> Result<RepoCheckProgress, StoreError> {
    serde_json::from_str(&row.progress)
        .map_err(|error| StoreError::Data(format!("invalid repo check progress JSON: {error}")))
}

fn write_progress(
    conn: &Connection,
    id: i64,
    progress: &RepoCheckProgress,
) -> Result<(), StoreError> {
    let text = serde_json::to_string(progress)
        .map_err(|error| StoreError::Data(format!("cannot serialize check progress: {error}")))?;
    conn.execute(
        "UPDATE jobs SET progress = ?2 WHERE id = ?1",
        params![id, text],
    )?;

    Ok(())
}

fn spec_of(progress: &RepoCheckProgress) -> RepoCheckSpec {
    RepoCheckSpec {
        repo: progress.repo.clone(),
        terms: progress.terms.clone(),
        paths: progress.paths.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn lease(
    conn: &Connection,
    row: &JobRow,
    worker: &str,
    provider: &str,
    step: &str,
    system: &str,
    prompt: String,
    settings: &JobSettings,
    now: Timestamp,
) -> Result<ClaimedStep, StoreError> {
    let lease = ids::new_lease();
    let expires = now + SignedDuration::from_secs(2 * settings.step_timeout_secs as i64);
    conn.execute(
        "UPDATE jobs SET state = 'running', step = ?2, lease = ?3, lease_expires_at = ?4,
         attempts = attempts + 1, worker = ?5, provider = ?6, updated_at = ?7 WHERE id = ?1",
        params![
            row.id,
            step,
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

fn finish(
    conn: &Connection,
    row: &JobRow,
    outcome: &str,
    commit: Option<&str>,
    reason: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let progress = progress_of(row)?;
    let stats = json!({
        "run": progress.run,
        "outcome": outcome,
        "commit": commit,
        "reason": reason,
    });
    let text = serde_json::to_string(&stats)
        .map_err(|error| StoreError::Data(format!("cannot serialize check stats: {error}")))?;
    conn.execute(
        "UPDATE jobs SET state = 'done', stats = ?2, failures = 0, lease = NULL,
         lease_expires_at = NULL, finished_at = ?3, updated_at = ?3 WHERE id = ?1",
        params![row.id, text, now.to_string()],
    )?;

    Ok(StepOutcome {
        job: row.id,
        state: JobState::Done,
        step: row.step.clone(),
        message: format!("repo check {outcome}"),
    })
}

pub(crate) fn claim_repo_check(
    conn: &Connection,
    worker: &str,
    offers: &[ProviderOffer],
    repos: &[String],
    settings: &JobSettings,
    now: Timestamp,
) -> Result<Option<ClaimAttempt>, StoreError> {
    let provider = provider_for("repo_check", settings, offers);
    let repos_json = serde_json::to_string(repos)
        .map_err(|error| StoreError::Data(format!("cannot serialize repos: {error}")))?;
    let row = conn
        .query_row(
            &format!(
                "SELECT {JOB_COLUMNS} FROM jobs WHERE state = 'pending'
                 AND job_type = 'repo_check'
                 AND ((step = 'gather'
                       AND json_extract(progress, '$.repo') IN
                           (SELECT value FROM json_each(?1)))
                      OR (step = 'verify' AND ?2))
                 ORDER BY id LIMIT 1"
            ),
            params![repos_json, provider.is_some()],
            job_row,
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(None);
    };
    let progress = progress_of(&row)?;

    if row.step == "gather" {
        let spec = spec_of(&progress);
        if spec.validate().is_err() {
            let mut row = row;
            let outcome = set_failed(conn, &mut row, "the check spec is invalid", now)?;
            let _ = outcome;

            return Ok(Some(ClaimAttempt::Again));
        }
        let prompt = serde_json::to_string(&spec)
            .map_err(|error| StoreError::Data(format!("cannot serialize the spec: {error}")))?;
        let step = lease(
            conn,
            &row,
            worker,
            GATHER_PROVIDER,
            "gather",
            "",
            prompt,
            settings,
            now,
        )?;

        return Ok(Some(ClaimAttempt::Claimed(Box::new(step))));
    }

    let Some((provider, max_input_chars)) = provider else {
        return Ok(None);
    };
    let Some(head) = load_record(conn, &progress.record, None)? else {
        let outcome = finish(conn, &row, "stale", None, "record no longer exists", now)?;
        let _ = outcome;

        return Ok(Some(ClaimAttempt::Again));
    };
    if !is_current(head.state.status) || head.state.content != progress.base_content {
        let outcome = finish(
            conn,
            &row,
            "stale",
            None,
            "the record changed since the check was queued",
            now,
        )?;
        let _ = outcome;

        return Ok(Some(ClaimAttempt::Again));
    }
    let Some(evidence) = progress.evidence.as_ref() else {
        let mut row = row;
        set_failed(conn, &mut row, "the check has no gathered evidence", now)?;

        return Ok(Some(ClaimAttempt::Again));
    };
    let prompt = match verify_prompt(&head, evidence, max_input_chars) {
        Ok(prompt) => prompt,
        Err(error) => {
            let message = format!("{error}; route repo_check to a provider with a larger context");
            let mut row = row;
            set_failed(conn, &mut row, &message, now)?;

            return Ok(Some(ClaimAttempt::Again));
        }
    };
    let step = lease(
        conn,
        &row,
        worker,
        &provider,
        "verify",
        VERIFY_SYSTEM,
        prompt,
        settings,
        now,
    )?;

    Ok(Some(ClaimAttempt::Claimed(Box::new(step))))
}

pub(crate) fn submit_repo_check(
    conn: &Connection,
    row: &mut JobRow,
    output: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    if output.len() > MAX_STEP_OUTPUT {
        return set_failed(conn, row, "model output is larger than 1 MiB", now);
    }
    let mut progress = progress_of(row)?;
    let spec = spec_of(&progress);

    if row.step == "gather" {
        let evidence: Evidence = match serde_json::from_str(output) {
            Ok(evidence) => evidence,
            Err(error) => {
                return set_failed(conn, row, &format!("invalid evidence JSON: {error}"), now);
            }
        };
        if let Err(error) = evidence.validate(&spec) {
            return set_failed(conn, row, &error, now);
        }
        progress.evidence = Some(evidence);
        write_progress(conn, row.id, &progress)?;
        set_pending(conn, row, &progress, "verify", now)?;
        row.state = JobState::Pending;
        row.step = "verify".to_string();

        return Ok(StepOutcome {
            job: row.id,
            state: JobState::Pending,
            step: "verify".to_string(),
            message: "gathered the evidence; verifying".to_string(),
        });
    }

    let verdict = match parse_verify(output) {
        Ok(verdict) => verdict,
        Err(error) => {
            return set_failed(conn, row, &error, now);
        }
    };
    let Some(evidence) = progress.evidence.clone() else {
        return set_failed(conn, row, "the check has no gathered evidence", now);
    };
    let verdict = check_quotes(&verdict, &evidence);
    let Some(head) = load_record(conn, &progress.record, None)? else {
        return finish(
            conn,
            row,
            "stale",
            Some(&evidence.commit),
            "record no longer exists",
            now,
        );
    };
    if !is_current(head.state.status) || head.state.content != progress.base_content {
        return finish(
            conn,
            row,
            "stale",
            Some(&evidence.commit),
            "the record changed since the check was queued",
            now,
        );
    }

    if verdict.result == VerdictResult::Unknown {
        return finish(
            conn,
            row,
            "unknown",
            Some(&evidence.commit),
            &verdict.reason,
            now,
        );
    }

    let mut state = head.state.clone();
    state.sources.push(Source::RepoCheck {
        repo: progress.repo.clone(),
        commit: evidence.commit.clone(),
        paths: progress.paths.clone(),
        result: verdict.result.as_str().to_string(),
        added_at: now,
    });
    if verdict.result == VerdictResult::Supported {
        state.status = crate::model::Status::Confirmed;
    } else {
        let (status, until) = contradicted_status(&head.state, evidence.committed_at);
        state.status = status;
        // A conflict keeps its window; an outdated claim is cut, never extended.
        if let Some(until) = until {
            state.content.valid_until = Some(
                state
                    .content
                    .valid_until
                    .map_or(until, |existing| existing.min(until)),
            );
        }
    }
    let from_fingerprint = state_fingerprint(&head.state);
    let written = write_version_tx(
        conn,
        &progress.record,
        head.version,
        state,
        &Change {
            action: Action::Check,
            device: None,
            restored_from: None,
        },
        now,
    )?;
    if written {
        let to_fingerprint =
            crate::store::consolidation::written_fingerprint(conn, &progress.record)?;
        let seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM consolidation_changes WHERE run_job = ?1",
            [progress.run],
            |row| row.get(0),
        )?;
        let quotes: Vec<String> = verdict
            .quotes
            .iter()
            .map(|quote| format!("{}:{} {}", quote.path, quote.line, quote.text))
            .collect();
        let operation = crate::consolidate::Operation {
            op: "repo_check".to_string(),
            reason: verdict.reason.clone(),
            evidence: {
                let mut evidence_lines = vec![
                    format!("repo {}", evidence.repo),
                    format!("commit {}", evidence.commit),
                    format!("committed {}", evidence.committed_at),
                ];
                evidence_lines.extend(quotes);
                evidence_lines
            },
        };
        let operations = serde_json::to_string(&vec![operation])
            .map_err(|error| StoreError::Data(format!("cannot serialize operations: {error}")))?;
        conn.execute(
            "INSERT INTO consolidation_changes
             (run_job, seq, record_id, from_version, from_fingerprint, to_version, to_fingerprint,
              check_job, operations, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                progress.run,
                seq,
                progress.record,
                head.version,
                from_fingerprint,
                head.version + 1,
                to_fingerprint,
                row.id,
                operations,
                now.to_string()
            ],
        )?;
    }

    finish(
        conn,
        row,
        verdict.result.as_str(),
        Some(&evidence.commit),
        &verdict.reason,
        now,
    )
}

pub(crate) fn waiting_checks(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<crate::api::CheckView>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, record_id, state, step, stats, last_error, progress FROM jobs
         WHERE job_type = 'repo_check' AND state = 'pending' AND step = 'gather'
         ORDER BY id LIMIT ?1",
    )?;
    let rows = statement.query_map([limit as i64], |row| {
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
        let stats: Option<Value> = stats.and_then(|text| serde_json::from_str(&text).ok());
        checks.push(crate::api::CheckView {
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

#[cfg(test)]
mod tests;
