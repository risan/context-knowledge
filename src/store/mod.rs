pub mod devices;
pub mod owner;
pub mod records;
pub mod schema;
pub mod search;
pub mod sessions;

use std::path::Path;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::{Connection, ErrorCode, TransactionBehavior};

use crate::model::{Change, RecordState};

pub const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub struct Store {
    conn: Connection,
}

#[derive(Debug)]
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
    VersionConflict { id: String, current_version: i64 },
    Invalid(String),
    Busy(String),
    Sqlite(rusqlite::Error),
    Data(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound(message) => write!(f, "{message}"),
            StoreError::VersionConflict {
                id,
                current_version,
            } => write!(
                f,
                "version conflict: {id} is now at version {current_version}"
            ),
            StoreError::Invalid(message) => write!(f, "{message}"),
            StoreError::Busy(message) => write!(f, "{message}"),
            StoreError::Sqlite(error) => write!(f, "{error}"),
            StoreError::Data(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for StoreError {}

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

        Self::setup(conn, true)
    }

    pub fn open_in_memory() -> Result<Store, StoreError> {
        let conn = Connection::open_in_memory()?;

        Self::setup(conn, false)
    }

    fn setup(mut conn: Connection, wal: bool) -> Result<Store, StoreError> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        if wal {
            enable_wal(&conn)?;
        }
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.set_transaction_behavior(TransactionBehavior::Immediate);

        let store = Store { conn };
        store.migrate()?;

        Ok(store)
    }

    fn migrate(&self) -> Result<(), StoreError> {
        loop {
            let transaction = self.conn.unchecked_transaction()?;
            let version: i64 =
                transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
            let available = MIGRATIONS_LEN as i64;

            if version > available {
                return Err(StoreError::Invalid(format!(
                    "database schema {version} is newer than this ck ({available})"
                )));
            }
            if version == available {
                transaction.commit()?;
                return Ok(());
            }

            transaction.execute_batch(schema::MIGRATIONS[version as usize])?;
            transaction.pragma_update(None, "user_version", version + 1)?;
            transaction.commit()?;
        }
    }
}

const MIGRATIONS_LEN: usize = schema::MIGRATIONS.len();
