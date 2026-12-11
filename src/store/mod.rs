pub mod consolidation;
pub mod corrections;
pub mod devices;
pub mod hybrid;
pub mod jobs;
pub mod owner;
pub mod pause;
pub mod portable;
pub mod reader;
pub mod records;
pub mod repo_checks;
pub mod rescope;
pub mod schema;
pub mod search;
pub mod sessions;
pub mod similar;
pub mod usage;
pub mod vectors;
pub mod web;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior};

use crate::embedding::{NotPrepared, Semantic};
use crate::model::{Change, RecordState};

pub const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub struct Store {
    conn: Connection,
    semantic: Option<Arc<Semantic>>,
    pauses: pause::ProviderPauses,
}

#[derive(Clone, Debug)]
pub struct StoredRecord {
    pub id: String,
    pub version: i64,
    pub current_version: i64,
    pub state: RecordState,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub change: Change,
}

#[derive(Debug)]
pub struct WriteResult {
    pub changed: bool,
    pub record: StoredRecord,
}

#[derive(Debug)]
pub enum StoreError {
    NotFound(String),
    NotPrepared { job: Option<i64>, text: String },
    Preparing(String),
    VersionConflict { id: String, current_version: i64 },
    Invalid(String),
    Busy(String),
    LeaseLost(String),
    Sqlite(rusqlite::Error),
    Data(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound(message) => write!(f, "{message}"),
            StoreError::NotPrepared { job: Some(job), .. } => {
                write!(f, "no prepared passage for job {job}")
            }
            StoreError::NotPrepared { job: None, .. } => {
                write!(f, "no prepared passage")
            }
            StoreError::Preparing(message) => write!(f, "{message}"),
            StoreError::VersionConflict {
                id,
                current_version,
            } => write!(
                f,
                "version conflict: {id} is now at version {current_version}"
            ),
            StoreError::Invalid(message) => write!(f, "{message}"),
            StoreError::Busy(message) => write!(f, "{message}"),
            StoreError::LeaseLost(message) => write!(f, "{message}"),
            StoreError::Sqlite(error) => write!(f, "{error}"),
            StoreError::Data(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl StoreError {
    /// Names the job a passage miss belongs to; any other error is unchanged.
    pub fn in_job(self, job: i64) -> StoreError {
        match self {
            StoreError::NotPrepared { job: None, text } => StoreError::NotPrepared {
                job: Some(job),
                text,
            },
            other => other,
        }
    }
}

impl From<NotPrepared> for StoreError {
    fn from(error: NotPrepared) -> StoreError {
        StoreError::NotPrepared {
            job: None,
            text: error.text,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match &error {
            rusqlite::Error::SqliteFailure(code, _)
                if matches!(
                    code.code,
                    ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
                ) =>
            {
                StoreError::Busy(error.to_string())
            }
            _ => StoreError::Sqlite(error),
        }
    }
}

// The journal_mode switch returns SQLITE_BUSY at once instead of waiting on the
// busy timeout, so two processes opening a new file would race here.
fn enable_wal(conn: &Connection) -> Result<(), StoreError> {
    let deadline = std::time::Instant::now() + BUSY_TIMEOUT;
    loop {
        let result = conn
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0));

        match result {
            Ok(_) => return Ok(()),
            Err(error) => {
                let busy = matches!(
                    &error,
                    rusqlite::Error::SqliteFailure(code, _)
                        if matches!(
                            code.code,
                            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
                        )
                );
                if !busy || std::time::Instant::now() >= deadline {
                    return Err(error.into());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Store, StoreError> {
        let conn = open_file(path)?;
        run_migrations(&conn, schema::MIGRATIONS)?;

        Ok(Store {
            conn,
            semantic: None,
            pauses: pause::ProviderPauses::default(),
        })
    }

    pub fn open_in_memory() -> Result<Store, StoreError> {
        let conn = open_memory()?;
        run_migrations(&conn, schema::MIGRATIONS)?;

        Ok(Store {
            conn,
            semantic: None,
            pauses: pause::ProviderPauses::default(),
        })
    }

    pub fn set_semantic(&mut self, semantic: Arc<Semantic>) {
        self.semantic = Some(semantic);
    }

    pub fn semantic(&self) -> Option<&Arc<Semantic>> {
        self.semantic.as_ref()
    }
}

pub(crate) fn open_file(path: &Path) -> Result<Connection, StoreError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            StoreError::Data(format!(
                "cannot create database directory {}: {error}",
                parent.display()
            ))
        })?;
    }

    let conn = Connection::open(path)?;
    configure(conn, true)
}

pub(crate) fn open_memory() -> Result<Connection, StoreError> {
    let conn = Connection::open_in_memory()?;
    configure(conn, false)
}

fn configure(mut conn: Connection, wal: bool) -> Result<Connection, StoreError> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    if wal {
        enable_wal(&conn)?;
    }
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.set_transaction_behavior(TransactionBehavior::Immediate);

    Ok(conn)
}

/// Applies the pending migrations with foreign keys off, so a migration can
/// rebuild a table others reference (the pragma is a no-op inside a
/// transaction); each migration's references are checked before it commits.
/// Foreign keys are on again afterwards, whatever happened.
pub(crate) fn run_migrations(conn: &Connection, migrations: &[&str]) -> Result<(), StoreError> {
    conn.pragma_update(None, "foreign_keys", false)?;
    let result = apply_migrations(conn, migrations);
    let restored = conn.pragma_update(None, "foreign_keys", true);
    result?;
    restored?;

    Ok(())
}

fn apply_migrations(conn: &Connection, migrations: &[&str]) -> Result<(), StoreError> {
    loop {
        let transaction = conn.unchecked_transaction()?;
        let version: i64 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let available = migrations.len() as i64;

        if version > available {
            return Err(StoreError::Invalid(format!(
                "database schema {version} is newer than this ck ({available})"
            )));
        }
        if version == available {
            transaction.commit()?;
            return Ok(());
        }

        transaction.execute_batch(migrations[version as usize])?;
        let broken: Option<String> = transaction
            .query_row("PRAGMA foreign_key_check", [], |row| row.get(0))
            .optional()?;
        if let Some(table) = broken {
            return Err(StoreError::Data(format!(
                "schema migration {} leaves a broken reference in {table}",
                version + 1
            )));
        }
        transaction.pragma_update(None, "user_version", version + 1)?;
        transaction.commit()?;
    }
}
