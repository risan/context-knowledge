use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::api::{ClaimedStep, JobState, JobView, StepOutcome};
use crate::correct::{
    Applied, CORRECT_SYSTEM, CorrectionProgress, MAX_RECOMPUTES, MarkRequest, Origin, apply,
    body_lines, fit_prompt, marks_for, normalize_note, parse_answer, remap, state_fingerprint,
};
use crate::model::{Action, Change};
use crate::store::jobs::{AUTO_RETRY_LIMIT, backoff_seconds, cut_error};
use crate::store::records::{load_record, write_version_tx};
use crate::store::{Store, StoreError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorrectionRequest {
    pub record: String,
    pub base_version: i64,
    pub base_fingerprint: Option<String>,
    pub marks: MarkRequest,
    pub note: String,
    pub origin: Origin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorrectionJob {
    pub id: i64,
    pub state: JobState,
    pub progress: CorrectionProgress,
    pub stats: Option<serde_json::Value>,
    pub last_error: Option<String>,
    pub retry_at: Option<Timestamp>,
    pub attempts: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

fn load_correction_progress(conn: &Connection, job: i64) -> Result<CorrectionProgress, StoreError> {
    let text: String = conn
        .query_row(
            "SELECT progress FROM jobs WHERE id = ?1 AND job_type = 'correction'",
            [job],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("no correction job {job}")))?;

    serde_json::from_str(&text)
        .map_err(|error| StoreError::Data(format!("invalid correction progress JSON: {error}")))
}

fn write_correction_progress(
    conn: &Connection,
    job: i64,
    progress: &CorrectionProgress,
) -> Result<(), StoreError> {
    let text = serde_json::to_string(progress)
        .map_err(|error| StoreError::Data(format!("cannot serialize job progress: {error}")))?;
    conn.execute(
        "UPDATE jobs SET progress = ?2 WHERE id = ?1",
        params![job, text],
    )?;

    Ok(())
}

fn conflict(
    conn: &Connection,
    job: i64,
    message: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let error = cut_error(message);
    conn.execute(
        "UPDATE job_failure_events SET count = count + 1 WHERE id = 1",
        [],
    )?;
    conn.execute(
        "UPDATE jobs SET state = 'failed', failures = failures + 1, last_error = ?2,
         retry_at = NULL, lease = NULL, lease_expires_at = NULL, worker = NULL, updated_at = ?3
         WHERE id = ?1",
        params![job, error, now.to_string()],
    )?;

    Ok(StepOutcome {
        job,
        state: JobState::Failed,
        step: "correct".to_string(),
        message: format!("failed: {error}"),
    })
}

fn fail_with_backoff(
    conn: &Connection,
    job: i64,
    error: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let failures: i64 =
        conn.query_row("SELECT failures FROM jobs WHERE id = ?1", [job], |row| {
            row.get(0)
        })?;
    let failures = failures + 1;
    let retry_at = if failures <= AUTO_RETRY_LIMIT {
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
         lease = NULL, lease_expires_at = NULL, updated_at = ?5 WHERE id = ?1",
        params![
            job,
            failures,
            error,
            retry_at.map(|value| value.to_string()),
            now.to_string()
        ],
    )?;

    Ok(StepOutcome {
        job,
        state: JobState::Failed,
        step: "correct".to_string(),
        message: format!("failed: {error}"),
    })
}

fn finish(
    conn: &Connection,
    job: i64,
    stats: &serde_json::Value,
    message: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let stats = serde_json::to_string(stats)
        .map_err(|error| StoreError::Data(format!("cannot serialize job stats: {error}")))?;
    // The progress is kept: the record page shows the note and the marked lines.
    conn.execute(
        "UPDATE jobs SET state = 'done', stats = ?2, failures = 0, lease = NULL,
         lease_expires_at = NULL, finished_at = ?3, updated_at = ?3 WHERE id = ?1",
        params![job, stats, now.to_string()],
    )?;

    Ok(StepOutcome {
        job,
        state: JobState::Done,
        step: "correct".to_string(),
        message: message.to_string(),
    })
}

/// Claims a pending correction job inside the caller's claim transaction.
/// `None` means the job took the conflict or failure path; the caller picks again.
pub(crate) fn claim_correction(
    conn: &Connection,
    job: i64,
    provider: &str,
    max_input_chars: usize,
    worker: &str,
    step_timeout_secs: u64,
    now: Timestamp,
) -> Result<Option<ClaimedStep>, StoreError> {
    let mut progress = load_correction_progress(conn, job)?;
    let Some(head) = load_record(conn, &progress.record, None)? else {
        let message = format!("conflict: record {} no longer exists", progress.record);
        conflict(conn, job, &message, now)?;

        return Ok(None);
    };
    let marks = match remap(
        &progress.base_title,
        &progress.base_body,
        &head.state.content.title,
        &head.state.content.body,
        &progress.marks,
    ) {
        Ok(marks) => marks,
        Err(why) => {
            let message = format!(
                "conflict: record {} changed in version {} ({}); mark the lines again",
                progress.record, head.version, why
            );
            conflict(conn, job, &message, now)?;

            return Ok(None);
        }
    };
    progress.base_version = head.version;
    progress.base_title = head.state.content.title.clone();
    progress.base_body = head.state.content.body.clone();
    progress.base_fingerprint = state_fingerprint(&head.state);
    progress.marks = marks;
    let prompt = match fit_prompt(
        &progress.record,
        &head.state,
        &progress.marks,
        &progress.note,
        &progress.origin,
        provider,
        max_input_chars,
    ) {
        Ok(prompt) => prompt,
        Err(error) => {
            write_correction_progress(conn, job, &progress)?;
            fail_with_backoff(conn, job, &error, now)?;

            return Ok(None);
        }
    };
    let progress_text = serde_json::to_string(&progress)
        .map_err(|error| StoreError::Data(format!("cannot serialize job progress: {error}")))?;
    let lease = crate::ids::new_lease();
    let expires =
        now + SignedDuration::from_secs(2 * i64::try_from(step_timeout_secs).unwrap_or(0));
    conn.execute(
        "UPDATE jobs SET state = 'running', step = 'correct', progress = ?2, lease = ?3,
         lease_expires_at = ?4, attempts = attempts + 1, worker = ?5, provider = ?6,
         updated_at = ?7 WHERE id = ?1",
        params![
            job,
            progress_text,
            lease,
            expires.to_string(),
            worker,
            provider,
            now.to_string()
        ],
    )?;

    Ok(Some(ClaimedStep {
        job,
        lease,
        job_type: "correction".to_string(),
        step: "correct".to_string(),
        provider: provider.to_string(),
        timeout_secs: step_timeout_secs,
        system: CORRECT_SYSTEM.to_string(),
        prompt,
    }))
}

/// Applies a correction answer inside the caller's submit transaction.
pub(crate) fn submit_correction(
    conn: &Connection,
    job: i64,
    output: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let mut progress = load_correction_progress(conn, job)?;
    let Some(head) = load_record(conn, &progress.record, None)? else {
        let message = format!("conflict: record {} no longer exists", progress.record);
        return conflict(conn, job, &message, now);
    };
    if head.version != progress.base_version
        || state_fingerprint(&head.state) != progress.base_fingerprint
    {
        progress.recomputes += 1;
        if progress.recomputes > MAX_RECOMPUTES {
            let message = format!(
                "conflict: record {} kept changing while it was corrected",
                progress.record
            );
            return conflict(conn, job, &message, now);
        }
        write_correction_progress(conn, job, &progress)?;
        conn.execute(
            "UPDATE jobs SET state = 'pending', step = 'correct', lease = NULL,
             lease_expires_at = NULL, updated_at = ?2 WHERE id = ?1",
            params![job, now.to_string()],
        )?;

        return Ok(StepOutcome {
            job,
            state: JobState::Pending,
            step: "correct".to_string(),
            message: format!(
                "record {} changed to version {}; correcting it again",
                progress.record, head.version
            ),
        });
    }

    let answer = match parse_answer(output, &progress.marks) {
        Ok(answer) => answer,
        Err(error) => return fail_with_backoff(conn, job, &error, now),
    };
    let applied = match apply(
        &head.state,
        &progress.marks,
        &answer,
        &progress.note,
        &progress.origin,
        now,
    ) {
        Ok(applied) => applied,
        Err(error) => return fail_with_backoff(conn, job, &error, now),
    };

    let from_version = head.version;
    match applied {
        Applied::Unchanged => {
            let stats = json!({"outcome": "unchanged", "from_version": from_version});
            finish(
                conn,
                job,
                &stats,
                &format!("correction of {}: no change", progress.record),
                now,
            )
        }
        Applied::Changed(state) => {
            let version = from_version + 1;
            let status = state.status.as_str().to_string();
            write_version_tx(
                conn,
                &progress.record,
                from_version,
                state,
                &Change {
                    action: Action::Correct,
                    device: None,
                    restored_from: None,
                },
                now,
            )?;
            let stats = json!({
                "outcome": "applied",
                "from_version": from_version,
                "version": version,
                "status": status,
            });
            finish(
                conn,
                job,
                &stats,
                &format!(
                    "correction of {}: version {version} ({status})",
                    progress.record
                ),
                now,
            )
        }
    }
}

impl Store {
    pub fn enqueue_correction(
        &mut self,
        request: &CorrectionRequest,
        now: Timestamp,
    ) -> Result<JobView, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let head = load_record(&transaction, &request.record, None)?
            .ok_or_else(|| StoreError::NotFound(format!("no record {}", request.record)))?;
        let fingerprint = state_fingerprint(&head.state);
        if head.version != request.base_version
            || request
                .base_fingerprint
                .as_ref()
                .is_some_and(|given| *given != fingerprint)
        {
            return Err(StoreError::VersionConflict {
                id: request.record.clone(),
                current_version: head.version,
            });
        }
        let marks = marks_for(&request.marks, body_lines(&head.state.content.body).len())
            .map_err(StoreError::Invalid)?;
        let note = normalize_note(&request.note).map_err(StoreError::Invalid)?;
        let progress = CorrectionProgress {
            record: request.record.clone(),
            origin: request.origin.clone(),
            note,
            requested_version: request.base_version,
            base_version: head.version,
            base_title: head.state.content.title.clone(),
            base_body: head.state.content.body.clone(),
            base_fingerprint: fingerprint,
            marks,
            recomputes: 0,
        };
        let progress_text = serde_json::to_string(&progress)
            .map_err(|error| StoreError::Data(format!("cannot serialize job progress: {error}")))?;
        transaction.execute(
            "INSERT INTO jobs (job_type, state, record_id, order_at, step, progress,
                               attempts, failures, created_at, updated_at)
             VALUES ('correction', 'pending', ?1, ?2, 'correct', ?3, 0, 0, ?2, ?2)",
            params![request.record, now.to_string(), progress_text],
        )?;
        let id = transaction.last_insert_rowid();
        transaction.commit()?;

        self.job(id)?
            .ok_or_else(|| StoreError::Data(format!("correction job {id} vanished")))
    }

    pub fn correction_jobs(
        &self,
        record: &str,
        limit: usize,
    ) -> Result<Vec<CorrectionJob>, StoreError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.conn.prepare(
            "SELECT id, state, progress, stats, last_error, retry_at, attempts, created_at,
                    updated_at, finished_at
             FROM jobs WHERE job_type = 'correction' AND record_id = ?1
             ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![record, limit], correction_row)?;

        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn correction_job(&self, id: i64) -> Result<Option<CorrectionJob>, StoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, state, progress, stats, last_error, retry_at, attempts,
                        created_at, updated_at, finished_at
                 FROM jobs WHERE id = ?1 AND job_type = 'correction'",
                [id],
                correction_row,
            )
            .optional()?;

        Ok(row)
    }
}

fn correction_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CorrectionJob> {
    let state: String = row.get(1)?;
    let state = JobState::parse(&state).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(1, "state".to_string(), rusqlite::types::Type::Text)
    })?;
    let progress_text: String = row.get(2)?;
    let progress = serde_json::from_str(&progress_text).map_err(|error| {
        rusqlite::Error::InvalidColumnType(
            2,
            format!("progress ({error})"),
            rusqlite::types::Type::Text,
        )
    })?;
    let stats_text: Option<String> = row.get(3)?;
    let stats = match stats_text {
        Some(text) => Some(serde_json::from_str(&text).map_err(|error| {
            rusqlite::Error::InvalidColumnType(
                3,
                format!("stats ({error})"),
                rusqlite::types::Type::Text,
            )
        })?),
        None => None,
    };
    let retry_at: Option<String> = row.get(5)?;
    let created_at: String = row.get(7)?;
    let updated_at: String = row.get(8)?;
    let finished_at: Option<String> = row.get(9)?;
    let parse = |text: &str| {
        text.parse::<Timestamp>().map_err(|error| {
            rusqlite::Error::InvalidColumnType(
                7,
                format!("timestamp ({error})"),
                rusqlite::types::Type::Text,
            )
        })
    };

    Ok(CorrectionJob {
        id: row.get(0)?,
        state,
        progress,
        stats,
        last_error: row.get(4)?,
        retry_at: retry_at.as_deref().map(parse).transpose()?,
        attempts: row.get(6)?,
        created_at: parse(&created_at)?,
        updated_at: parse(&updated_at)?,
        finished_at: finished_at.as_deref().map(parse).transpose()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ClaimedStep, JobState, ProviderOffer, StepOutcome};
    use crate::config::JobSettings;
    use crate::correct::{
        CORRECT_SYSTEM, CorrectionProgress, MarkRequest, Origin, state_fingerprint,
    };
    use crate::model::{
        self, Action, Author, Change, Harness, RecordContent, RecordState, Source, Status, Turn,
    };
    use crate::store::sessions::SessionMeta;
    use crate::store::{Store, StoredRecord};
    use jiff::Timestamp;
    use serde_json::{Value, json};

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn content(title: &str, body: &str) -> RecordContent {
        RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn seed(store: &mut Store, title: &str, body: &str) -> StoredRecord {
        store
            .create_record(
                RecordState::new_from_client(content(title, body), "seed", model::now()),
                &Change {
                    action: Action::Add,
                    device: Some("seed".to_string()),
                    restored_from: None,
                },
            )
            .unwrap()
    }

    fn owner_edit(store: &mut Store, id: &str, body: &str) -> StoredRecord {
        let head = store.get_record(id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.content.body = body.to_string();
        store
            .write_version(
                id,
                head.version,
                state,
                &Change {
                    action: Action::Edit,
                    device: Some("owner".to_string()),
                    restored_from: None,
                },
            )
            .unwrap()
            .record
    }

    fn offers() -> Vec<ProviderOffer> {
        vec![ProviderOffer {
            name: "fake".to_string(),
            max_input_chars: 150_000,
        }]
    }

    fn settings() -> JobSettings {
        JobSettings::default()
    }

    fn claim_with(
        store: &mut Store,
        settings: &JobSettings,
        offers: &[ProviderOffer],
    ) -> Option<ClaimedStep> {
        store
            .claim_step("worker", offers, settings, model::now())
            .unwrap()
    }

    fn claim(store: &mut Store) -> ClaimedStep {
        claim_with(store, &settings(), &offers()).expect("a claimable step")
    }

    fn submit(store: &mut Store, step: &ClaimedStep, output: &str) -> StepOutcome {
        store
            .submit_step(step.job, &step.lease, output, &settings(), model::now())
            .unwrap()
    }

    fn request_for(store: &Store, id: &str, marks: MarkRequest) -> CorrectionRequest {
        let head = store.get_record(id).unwrap().unwrap();
        CorrectionRequest {
            record: id.to_string(),
            base_version: head.version,
            base_fingerprint: Some(state_fingerprint(&head.state)),
            marks,
            note: "this line is wrong".to_string(),
            origin: Origin::Owner,
        }
    }

    fn enqueue(store: &mut Store, request: &CorrectionRequest) -> JobView {
        store
            .enqueue_correction(request, at("2026-12-01T00:00:00Z"))
            .unwrap()
    }

    fn enqueue_lines(store: &mut Store, id: &str, lines: Vec<usize>) {
        let request = request_for(
            store,
            id,
            MarkRequest::Lines {
                title: false,
                lines,
            },
        );
        enqueue(store, &request);
    }

    fn enqueue_whole(store: &mut Store, id: &str) {
        let request = request_for(store, id, MarkRequest::WholeRecord);
        enqueue(store, &request);
    }

    fn answer_text(
        runs: &[(usize, usize, &str)],
        title: Option<&str>,
        states: bool,
        quote: Option<&str>,
    ) -> String {
        let replacements: Vec<Value> = runs
            .iter()
            .map(|(from, to, text)| json!({"from": from, "to": to, "text": text}))
            .collect();
        json!({
            "title": title,
            "replacements": replacements,
            "note_states_change": states,
            "note_quote": quote,
        })
        .to_string()
    }

    fn version_count(store: &Store, id: &str) -> i64 {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM record_versions WHERE record_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn correction_count(store: &Store) -> i64 {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE job_type = 'correction'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn enqueue_checks_the_record_version_and_marks() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        let good = request_for(
            &store,
            &record.id,
            MarkRequest::Lines {
                title: false,
                lines: vec![2, 3],
            },
        );

        let mut unknown = good.clone();
        unknown.record = "0123456789".to_string();
        assert!(matches!(
            store.enqueue_correction(&unknown, model::now()),
            Err(crate::store::StoreError::NotFound(_))
        ));

        owner_edit(&mut store, &record.id, "one\ntwo\nthree\nFOUR");
        let stale = request_for(
            &store,
            &record.id,
            MarkRequest::Lines {
                title: false,
                lines: vec![2],
            },
        );
        let mut stale_version = stale.clone();
        stale_version.base_version = 1;
        assert!(matches!(
            store.enqueue_correction(&stale_version, model::now()),
            Err(crate::store::StoreError::VersionConflict { .. })
        ));

        let mut stale_fingerprint = stale.clone();
        stale_fingerprint.base_fingerprint = Some("0".repeat(64));
        assert!(matches!(
            store.enqueue_correction(&stale_fingerprint, model::now()),
            Err(crate::store::StoreError::VersionConflict { .. })
        ));

        let mut bad_line = stale.clone();
        bad_line.marks = MarkRequest::Lines {
            title: false,
            lines: vec![9],
        };
        assert!(matches!(
            store.enqueue_correction(&bad_line, model::now()),
            Err(crate::store::StoreError::Invalid(_))
        ));

        assert_eq!(correction_count(&store), 0);
        let job = enqueue(&mut store, &stale);
        assert_eq!(job.state, JobState::Pending);
        assert_eq!(job.step, "correct");
        assert_eq!(job.record.as_deref(), Some(record.id.as_str()));
        assert_eq!(correction_count(&store), 1);
    }

    #[test]
    fn claim_sends_the_correction_prompt() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        enqueue_lines(&mut store, &record.id, vec![2, 3]);

        let step = claim(&mut store);

        assert_eq!(step.job_type, "correction");
        assert_eq!(step.step, "correct");
        assert_eq!(step.system, CORRECT_SYSTEM);
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        assert_eq!(prompt["marked"]["runs"], json!([{"from": 2, "to": 3}]));
    }

    #[test]
    fn correction_jobs_have_no_passages_to_prepare() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        enqueue_lines(&mut store, &record.id, vec![2, 3]);
        let step = claim(&mut store);
        // Extraction progress cannot read this, so only the job-type check keeps
        // the helpers from parsing correction progress as extraction progress.
        store
            .conn
            .execute(
                "UPDATE jobs SET progress = json_set(progress, '$.findings', 'not a list')
                 WHERE id = ?1",
                [step.job],
            )
            .unwrap();

        assert_eq!(
            store
                .job_passages(
                    step.job,
                    crate::consolidate::MIN_BATCH_ITEMS,
                    crate::model::now()
                )
                .unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            store.submit_passages(step.job, &step.lease, "{}").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn corrections_are_claimed_before_extraction_jobs() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        let started = at("2026-11-01T00:00:00Z");
        let meta = SessionMeta {
            harness: Harness::Claude,
            native_id: "s1".to_string(),
            parent: None,
            cwd: "/work".to_string(),
            repo: None,
            started_at: started,
        };
        store
            .append_turns(
                "laptop",
                &meta,
                0,
                &[Turn {
                    author: Author::User,
                    at: Some(started),
                    text: "the server listens on port 7878".to_string(),
                }],
                started,
            )
            .unwrap();
        enqueue_lines(&mut store, &record.id, vec![2]);
        let settle_none = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };

        let first = claim_with(&mut store, &settle_none, &offers()).unwrap();
        assert_eq!(first.job_type, "correction");

        let second = claim_with(&mut store, &settle_none, &offers()).unwrap();
        assert_eq!(second.job_type, "extraction");
    }

    #[test]
    fn routed_correction_waits_for_its_provider() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let routed = JobSettings {
            routes: std::collections::BTreeMap::from([(
                "correction".to_string(),
                "other".to_string(),
            )]),
            ..JobSettings::default()
        };

        assert!(claim_with(&mut store, &routed, &offers()).is_none());

        let other = [ProviderOffer {
            name: "other".to_string(),
            max_input_chars: 150_000,
        }];
        let step = claim_with(&mut store, &routed, &other).unwrap();
        assert_eq!(step.provider, "other");
    }

    #[test]
    fn submit_applies_the_correction_as_a_new_version() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        enqueue_lines(&mut store, &record.id, vec![2, 3]);
        let step = claim(&mut store);

        let outcome = submit(
            &mut store,
            &step,
            &answer_text(&[(2, 3, "TWO\nTHREE")], None, false, None),
        );

        assert_eq!(outcome.state, JobState::Done);
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.version, 2);
        assert_eq!(head.state.content.body, "one\nTWO\nTHREE\nfour");
        assert_eq!(head.state.status, Status::Unverified);
        assert_eq!(head.change.action, Action::Correct);
        assert_eq!(head.change.device, None);
        let job = store.correction_job(step.job).unwrap().unwrap();
        assert_eq!(job.state, JobState::Done);
        assert_eq!(job.stats.as_ref().unwrap()["version"], 2);
        assert_eq!(job.stats.as_ref().unwrap()["from_version"], 1);
    }

    #[test]
    fn owner_note_that_states_the_change_is_confirmed() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "the port is 8000");
        let mut request = request_for(
            &store,
            &record.id,
            MarkRequest::Lines {
                title: false,
                lines: vec![1],
            },
        );
        request.note = "the port is 8080, not 8000".to_string();
        enqueue(&mut store, &request);
        let step = claim(&mut store);

        submit(
            &mut store,
            &step,
            &answer_text(
                &[(1, 1, "The port is 8080.")],
                None,
                true,
                Some("the port is 8080"),
            ),
        );

        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.state.status, Status::Confirmed);
        assert_eq!(
            head.state.sources.last(),
            Some(&Source::Owner {
                note: Some(request.note.clone()),
                added_at: head.updated_at,
            })
        );
    }

    #[test]
    fn flagged_correction_is_unverified_with_a_client_source() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        let mut request = request_for(&store, &record.id, MarkRequest::WholeRecord);
        request.origin = Origin::Agent {
            device: "laptop".to_string(),
        };
        request.note = "the port is 8080".to_string();
        enqueue(&mut store, &request);
        let step = claim(&mut store);

        submit(
            &mut store,
            &step,
            &answer_text(
                &[(1, 2, "The port is 8080.")],
                Some("Port"),
                true,
                Some("the port is 8080"),
            ),
        );

        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.state.status, Status::Unverified);
        assert!(head.state.sources.iter().any(|source| matches!(
            source,
            Source::Client { device, .. } if device == "laptop"
        )));
        assert!(
            !head
                .state
                .sources
                .iter()
                .any(|source| matches!(source, Source::Owner { .. }))
        );
    }

    #[test]
    fn edit_after_the_claim_is_recomputed_not_overwritten() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        enqueue_lines(&mut store, &record.id, vec![2, 3]);
        let first = claim(&mut store);
        owner_edit(&mut store, &record.id, "one\ntwo\nthree\nFOUR");

        let outcome = submit(
            &mut store,
            &first,
            &answer_text(&[(2, 3, "TWO\nTHREE")], None, false, None),
        );

        assert_eq!(outcome.state, JobState::Pending);
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.version, 2);
        assert_eq!(head.state.content.body, "one\ntwo\nthree\nFOUR");

        let second = claim(&mut store);
        let prompt: Value = serde_json::from_str(&second.prompt).unwrap();
        assert_eq!(prompt["marked"]["runs"], json!([{"from": 2, "to": 3}]));
        assert_eq!(prompt["record"]["lines"][3]["text"], "FOUR");
        let outcome = submit(
            &mut store,
            &second,
            &answer_text(&[(2, 3, "TWO\nTHREE")], None, false, None),
        );
        assert_eq!(outcome.state, JobState::Done);
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.version, 3);
        assert_eq!(head.state.content.body, "one\nTWO\nTHREE\nFOUR");
    }

    #[test]
    fn edit_of_a_marked_line_becomes_a_conflict() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        enqueue_lines(&mut store, &record.id, vec![2, 3]);
        let first = claim(&mut store);
        owner_edit(&mut store, &record.id, "one\nTWO\nthree\nfour");
        let outcome = submit(
            &mut store,
            &first,
            &answer_text(&[(2, 3, "X\nY")], None, false, None),
        );
        assert_eq!(outcome.state, JobState::Pending);

        assert!(claim_with(&mut store, &settings(), &offers()).is_none());

        let job = store.correction_job(first.job).unwrap().unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert!(
            job.last_error
                .as_deref()
                .unwrap_or("")
                .starts_with("conflict:")
        );
        assert_eq!(job.retry_at, None);
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.version, 2);
        assert_eq!(head.state.content.body, "one\nTWO\nthree\nfour");

        store
            .job_tick(
                &settings(),
                model::now() + jiff::SignedDuration::from_secs(86_400),
            )
            .unwrap();
        assert_eq!(
            store.correction_job(first.job).unwrap().unwrap().state,
            JobState::Failed
        );
    }

    #[test]
    fn edit_before_the_claim_is_remapped() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        enqueue_lines(&mut store, &record.id, vec![2, 3]);
        owner_edit(&mut store, &record.id, "zero\none\ntwo\nthree\nfour");

        let step = claim(&mut store);

        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        assert_eq!(prompt["marked"]["runs"], json!([{"from": 3, "to": 4}]));
        assert_eq!(prompt["record"]["lines"][0]["text"], "zero");
    }

    #[test]
    fn new_evidence_during_the_run_is_recomputed() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let first = claim(&mut store);
        let head = store.get_record(&record.id).unwrap().unwrap();
        store
            .write_version(
                &record.id,
                head.version,
                head.state
                    .owner_confirm(Some("the port is 8080".to_string()), model::now()),
                &Change {
                    action: Action::Confirm,
                    device: Some("owner".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();

        let outcome = submit(
            &mut store,
            &first,
            &answer_text(&[(2, 2, "TWO")], None, false, None),
        );
        assert_eq!(outcome.state, JobState::Pending);
        assert_eq!(
            store
                .correction_job(first.job)
                .unwrap()
                .unwrap()
                .progress
                .recomputes,
            1
        );
        assert_eq!(store.get_record(&record.id).unwrap().unwrap().version, 2);

        let second = claim(&mut store);
        let prompt: Value = serde_json::from_str(&second.prompt).unwrap();
        assert!(
            prompt["sources"].to_string().contains("the port is 8080"),
            "{}",
            prompt["sources"]
        );
        submit(
            &mut store,
            &second,
            &answer_text(&[(2, 2, "TWO")], None, false, None),
        );
        let job = store.correction_job(first.job).unwrap().unwrap();
        assert_eq!(job.state, JobState::Done);
        assert_eq!(job.stats.as_ref().unwrap()["from_version"], 2);
        assert_eq!(store.get_record(&record.id).unwrap().unwrap().version, 3);
    }

    #[test]
    fn window_change_during_the_run_is_recomputed() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let first = claim(&mut store);
        let head = store.get_record(&record.id).unwrap().unwrap();
        let mut windowed = head.state.clone();
        windowed.content.valid_until = Some(at("2026-12-20T00:00:00Z"));
        store
            .write_version(
                &record.id,
                head.version,
                windowed,
                &Change {
                    action: Action::Edit,
                    device: Some("laptop".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();

        let outcome = submit(
            &mut store,
            &first,
            &answer_text(&[(2, 2, "TWO")], None, false, None),
        );
        assert_eq!(outcome.state, JobState::Pending);
        assert_eq!(store.get_record(&record.id).unwrap().unwrap().version, 2);

        let second = claim(&mut store);
        let prompt: Value = serde_json::from_str(&second.prompt).unwrap();
        assert_eq!(prompt["record"]["valid_until"], "2026-12-20T00:00:00Z");
    }

    #[test]
    fn replace_import_during_the_run_loses_the_lease_and_reprompts() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let first = claim(&mut store);
        let mut history = store.record_history(&record.id).unwrap().unwrap();
        let now = model::now();
        history
            .versions
            .last_mut()
            .unwrap()
            .state
            .sources
            .push(Source::Owner {
                note: Some("imported evidence".to_string()),
                added_at: now,
            });
        store.import_histories(vec![Ok(history)], true).unwrap();

        let error = store
            .submit_step(
                first.job,
                &first.lease,
                &answer_text(&[(2, 2, "TWO")], None, false, None),
                &settings(),
                model::now(),
            )
            .unwrap_err();
        assert!(
            matches!(error, crate::store::StoreError::LeaseLost(_)),
            "{error:?}"
        );

        let second = claim(&mut store);
        let prompt: Value = serde_json::from_str(&second.prompt).unwrap();
        assert!(
            prompt["sources"].to_string().contains("imported evidence"),
            "{}",
            prompt["sources"]
        );
    }

    #[test]
    fn submit_recomputes_when_the_state_differs_under_the_same_version() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let first = claim(&mut store);
        let sources = serde_json::to_string(&vec![Source::Client {
            device: "laptop".to_string(),
            added_at: model::now(),
        }])
        .unwrap();
        store
            .conn
            .execute(
                "UPDATE record_versions SET sources = ?2 WHERE record_id = ?1 AND version = 1",
                rusqlite::params![record.id, sources],
            )
            .unwrap();

        let outcome = submit(
            &mut store,
            &first,
            &answer_text(&[(2, 2, "TWO")], None, false, None),
        );

        assert_eq!(outcome.state, JobState::Pending);
        assert_eq!(
            store
                .correction_job(first.job)
                .unwrap()
                .unwrap()
                .progress
                .recomputes,
            1
        );
        assert_eq!(version_count(&store, &record.id), 1);
    }

    #[test]
    fn enqueue_refuses_text_replaced_under_the_same_version() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree");
        let head = store.get_record(&record.id).unwrap().unwrap();
        let fingerprint = state_fingerprint(&head.state);
        let mut history = store.record_history(&record.id).unwrap().unwrap();
        history.versions.last_mut().unwrap().state.content.body = "three\ntwo\none".to_string();
        store.import_histories(vec![Ok(history)], true).unwrap();

        let mut request = CorrectionRequest {
            record: record.id.clone(),
            base_version: 1,
            base_fingerprint: Some(fingerprint),
            marks: MarkRequest::Lines {
                title: false,
                lines: vec![2],
            },
            note: "this line is wrong".to_string(),
            origin: Origin::Owner,
        };
        assert!(matches!(
            store.enqueue_correction(&request, model::now()),
            Err(crate::store::StoreError::VersionConflict { .. })
        ));
        assert_eq!(correction_count(&store), 0);

        request.base_fingerprint = None;
        enqueue(&mut store, &request);
        let job = store.correction_job(1).unwrap().unwrap();
        assert_eq!(job.progress.base_body, "three\ntwo\none");
    }

    #[test]
    fn record_that_keeps_changing_fails_after_three_recomputes() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        enqueue_lines(&mut store, &record.id, vec![2, 3]);

        for round in 0..4 {
            let step = claim(&mut store);
            owner_edit(
                &mut store,
                &record.id,
                &format!("one\ntwo\nthree\nfour {round}"),
            );
            let outcome = submit(
                &mut store,
                &step,
                &answer_text(&[(2, 3, "TWO\nTHREE")], None, false, None),
            );
            if round < 3 {
                assert_eq!(outcome.state, JobState::Pending, "round {round}");
            } else {
                assert_eq!(outcome.state, JobState::Failed, "round {round}");
            }
        }

        let job = store.correction_job(1).unwrap().unwrap();
        assert!(
            job.last_error
                .as_deref()
                .unwrap_or("")
                .contains("kept changing"),
            "{:?}",
            job.last_error
        );

        store.retry_job(1, model::now()).unwrap();
        let step = claim(&mut store);
        let outcome = submit(
            &mut store,
            &step,
            &answer_text(&[(2, 3, "TWO\nTHREE")], None, false, None),
        );
        assert_eq!(outcome.state, JobState::Done);
        assert_eq!(
            store
                .get_record(&record.id)
                .unwrap()
                .unwrap()
                .state
                .content
                .body,
            "one\nTWO\nTHREE\nfour 3"
        );
    }

    #[test]
    fn invalid_answer_fails_and_changes_nothing() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let step = claim(&mut store);

        let outcome = submit(&mut store, &step, &answer_text(&[], None, false, None));

        assert_eq!(outcome.state, JobState::Failed);
        let job = store.correction_job(step.job).unwrap().unwrap();
        assert!(job.retry_at.is_some());
        assert_eq!(version_count(&store, &record.id), 1);

        store.retry_job(step.job, model::now()).unwrap();
        let retried = claim(&mut store);
        let outcome = submit(
            &mut store,
            &retried,
            &answer_text(&[(2, 2, "TWO")], None, false, None),
        );
        assert_eq!(outcome.state, JobState::Done);
        assert_eq!(
            store
                .get_record(&record.id)
                .unwrap()
                .unwrap()
                .state
                .content
                .body,
            "one\nTWO"
        );
    }

    #[test]
    fn provider_failure_leaves_the_record_unchanged() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let step = claim(&mut store);

        let outcome = store
            .fail_step(
                step.job,
                &step.lease,
                "provider answered 503",
                &settings(),
                model::now(),
            )
            .unwrap();

        assert_eq!(outcome.state, JobState::Failed);
        assert_eq!(version_count(&store, &record.id), 1);
        let status = store.jobs_status(&settings(), model::now()).unwrap();
        assert!(status.failed.iter().any(|job| {
            job.id == step.job && job.record.as_deref() == Some(record.id.as_str())
        }));
    }

    #[test]
    fn failed_correction_retries_after_its_backoff() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let step = claim(&mut store);
        let failed_at = model::now();
        store
            .fail_step(
                step.job,
                &step.lease,
                "provider answered 503",
                &settings(),
                failed_at,
            )
            .unwrap();
        let failed = store.correction_job(step.job).unwrap().unwrap();
        let retry_at = failed.retry_at.expect("a backoff retry time");

        store
            .job_tick(&settings(), retry_at - jiff::SignedDuration::from_secs(1))
            .unwrap();
        assert_eq!(
            store.correction_job(step.job).unwrap().unwrap().state,
            JobState::Failed
        );

        let report = store.job_tick(&settings(), retry_at).unwrap();
        assert_eq!(report.requeued, 1);
        let requeued = store.correction_job(step.job).unwrap().unwrap();
        assert_eq!(requeued.state, JobState::Pending);
        assert_eq!(requeued.retry_at, None);
        assert_eq!(requeued.progress, failed.progress);

        let retried = claim(&mut store);
        let outcome = submit(
            &mut store,
            &retried,
            &answer_text(&[(2, 2, "TWO")], None, false, None),
        );
        assert_eq!(outcome.state, JobState::Done);
        assert_eq!(version_count(&store, &record.id), 2);
    }

    #[test]
    fn oversized_record_fails_with_a_capacity_error() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", &"x".repeat(90_000));
        enqueue_whole(&mut store, &record.id);

        let small = [ProviderOffer {
            name: "fake".to_string(),
            max_input_chars: 32_000,
        }];
        assert!(claim_with(&mut store, &settings(), &small).is_none());

        let job = store.correction_job(1).unwrap().unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert!(
            job.last_error.as_deref().unwrap_or("").contains("needs"),
            "{:?}",
            job.last_error
        );
    }

    #[test]
    fn unchanged_answer_finishes_without_a_version() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let step = claim(&mut store);

        let outcome = submit(
            &mut store,
            &step,
            &answer_text(&[(2, 2, "two")], None, false, None),
        );

        assert_eq!(outcome.state, JobState::Done);
        assert_eq!(version_count(&store, &record.id), 1);
        let job = store.correction_job(step.job).unwrap().unwrap();
        assert_eq!(job.stats.as_ref().unwrap()["outcome"], "unchanged");
    }

    #[test]
    fn two_corrections_apply_in_turn() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree\nfour");
        enqueue_lines(&mut store, &record.id, vec![2]);
        enqueue_lines(&mut store, &record.id, vec![4]);

        let first = claim(&mut store);
        submit(
            &mut store,
            &first,
            &answer_text(&[(2, 2, "TWO")], None, false, None),
        );
        let second = claim(&mut store);
        submit(
            &mut store,
            &second,
            &answer_text(&[(4, 4, "FOUR")], None, false, None),
        );

        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.version, 3);
        assert_eq!(head.state.content.body, "one\nTWO\nthree\nFOUR");
    }

    #[test]
    fn replaced_record_text_is_detected() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo\nthree");
        enqueue_lines(&mut store, &record.id, vec![2]);
        let mut history = store.record_history(&record.id).unwrap().unwrap();
        history.versions.last_mut().unwrap().state.content.body = "one\nCHANGED\nthree".to_string();
        store.import_histories(vec![Ok(history)], true).unwrap();

        assert!(claim_with(&mut store, &settings(), &offers()).is_none());

        let job = store.correction_job(1).unwrap().unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert!(
            job.last_error
                .as_deref()
                .unwrap_or("")
                .starts_with("conflict:"),
            "{:?}",
            job.last_error
        );
        assert_eq!(
            store
                .get_record(&record.id)
                .unwrap()
                .unwrap()
                .state
                .content
                .body,
            "one\nCHANGED\nthree"
        );
    }

    #[test]
    fn missing_record_takes_the_conflict_path() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);
        store
            .import_histories(
                Vec::<Result<crate::store::portable::RecordHistory, String>>::new(),
                true,
            )
            .unwrap();

        assert!(claim_with(&mut store, &settings(), &offers()).is_none());

        let job = store.correction_job(1).unwrap().unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert!(
            job.last_error
                .as_deref()
                .unwrap_or("")
                .contains("no longer exists"),
            "{:?}",
            job.last_error
        );
    }

    #[test]
    fn extraction_job_views_have_no_record() {
        let mut store = Store::open_in_memory().unwrap();
        let started = at("2026-11-01T00:00:00Z");
        let meta = SessionMeta {
            harness: Harness::Codex,
            native_id: "s1".to_string(),
            parent: None,
            cwd: "/work".to_string(),
            repo: None,
            started_at: started,
        };
        store
            .append_turns(
                "laptop",
                &meta,
                0,
                &[Turn {
                    author: Author::User,
                    at: Some(started),
                    text: "a fact".to_string(),
                }],
                started,
            )
            .unwrap();
        store.job_tick(&settings(), model::now()).unwrap();

        assert_eq!(store.job(1).unwrap().unwrap().record, None);
    }

    #[test]
    fn status_lists_correction_jobs_with_their_record() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);

        let status = store.jobs_status(&settings(), model::now()).unwrap();
        assert!(
            status
                .pending
                .iter()
                .any(|job| job.record.as_deref() == Some(record.id.as_str()))
        );
        let text = crate::cli::output::jobs_text(&status);
        assert!(text.contains(&format!("record {}", record.id)), "{text}");
    }

    #[test]
    fn progress_round_trips_through_the_job_table() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "one\ntwo");
        enqueue_lines(&mut store, &record.id, vec![2]);

        let job = store.correction_job(1).unwrap().unwrap();
        let progress: CorrectionProgress = job.progress.clone();
        assert_eq!(progress.record, record.id);
        assert_eq!(progress.requested_version, 1);
        assert_eq!(progress.base_version, 1);
        assert_eq!(progress.base_title, "Title");
        assert_eq!(progress.recomputes, 0);
        assert!(job.stats.is_none());
        assert_eq!(store.correction_jobs(&record.id, 20).unwrap().len(), 1);
        assert!(store.correction_jobs("0123456789", 20).unwrap().is_empty());
        assert!(store.correction_job(99).unwrap().is_none());
    }
}
