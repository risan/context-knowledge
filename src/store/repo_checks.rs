//! Repository check jobs: a gather step on a client with the checkout, and a
//! verify step on any provider worker (C5).

use jiff::Timestamp;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::checks::Evidence;
use crate::model::RecordContent;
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
