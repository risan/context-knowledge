use std::fs::File;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::api::CollectRunReport;
use crate::collect::SessionHeader;
use crate::model::{self, Harness};
use crate::{store, store::StoreError};

pub const STATE_MIGRATIONS: &[&str] = &[STATE_MIGRATION_1];

const STATE_MIGRATION_1: &str = r#"
CREATE TABLE setup (id INTEGER PRIMARY KEY CHECK (id = 1), setup_at TEXT NOT NULL) STRICT;

CREATE TABLE headers (source TEXT PRIMARY KEY, header TEXT NOT NULL) STRICT;

CREATE TABLE last_run (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    report TEXT NOT NULL,
    delivered INTEGER NOT NULL,
    delivery_error TEXT
) STRICT;

CREATE TABLE positions (
    harness TEXT NOT NULL,
    native_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    turns INTEGER NOT NULL,
    carry_message TEXT,
    carry_depth INTEGER NOT NULL DEFAULT 0,
    carry_in_key INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (harness, native_id)
) STRICT;
"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Carry {
    pub message: String,
    pub depth: u32,
    pub in_key: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    pub offset: i64,
    pub turns: i64,
    pub carry: Option<Carry>,
}

impl Position {
    pub fn start(harness: Harness) -> Position {
        let offset = match harness {
            Harness::Opencode => -1,
            _ => 0,
        };

        Position {
            offset,
            turns: 0,
            carry: None,
        }
    }
}

pub struct CollectState {
    conn: Connection,
}

fn open_error(path: &Path, error: StoreError) -> String {
    format!("cannot open the collect state {}: {error}", path.display())
}

impl CollectState {
    pub fn open(path: &Path) -> Result<CollectState, String> {
        let conn = store::open_file(path).map_err(|error| open_error(path, error))?;
        store::run_migrations(&conn, STATE_MIGRATIONS).map_err(|error| open_error(path, error))?;

        Ok(CollectState { conn })
    }

    pub fn open_in_memory() -> Result<CollectState, String> {
        let conn = store::open_memory().map_err(|error| error.to_string())?;
        store::run_migrations(&conn, STATE_MIGRATIONS).map_err(|error| error.to_string())?;

        Ok(CollectState { conn })
    }

    pub fn open_existing(path: &Path) -> Option<CollectState> {
        if !path.is_file() {
            return None;
        }

        CollectState::open(path).ok()
    }

    pub fn setup_at(&self) -> Option<Timestamp> {
        let text: Option<String> = self
            .conn
            .query_row("SELECT setup_at FROM setup WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()
            .ok()
            .flatten();

        text.and_then(|text| text.parse().ok())
    }

    pub fn record_setup(&mut self, at: Timestamp) -> Result<Timestamp, String> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO setup (id, setup_at) VALUES (1, ?1)",
                [at.to_string()],
            )
            .map_err(|error| format!("cannot save the setup time: {error}"))?;

        self.setup_at()
            .ok_or_else(|| "cannot read back the saved setup time".to_string())
    }

    pub fn position(&self, harness: Harness, native_id: &str) -> Option<Position> {
        let row: Option<(i64, i64, Option<String>, i64, i64)> = self
            .conn
            .query_row(
                "SELECT position, turns, carry_message, carry_depth, carry_in_key
                 FROM positions WHERE harness = ?1 AND native_id = ?2",
                params![harness.as_str(), native_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten();

        row.map(|(offset, turns, message, depth, in_key)| Position {
            offset,
            turns,
            carry: message.map(|message| Carry {
                message,
                depth: depth.max(0) as u32,
                in_key: in_key != 0,
            }),
        })
    }

    pub fn save_position(
        &self,
        harness: Harness,
        native_id: &str,
        position: &Position,
    ) -> Result<(), String> {
        let carry = position
            .carry
            .as_ref()
            .filter(|carry| carry.depth > 0 || carry.in_key);

        self.conn
            .execute(
                "INSERT INTO positions
                 (harness, native_id, position, turns, carry_message, carry_depth,
                  carry_in_key, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (harness, native_id) DO UPDATE
                 SET position = excluded.position, turns = excluded.turns,
                     carry_message = excluded.carry_message,
                     carry_depth = excluded.carry_depth,
                     carry_in_key = excluded.carry_in_key,
                     updated_at = excluded.updated_at",
                params![
                    harness.as_str(),
                    native_id,
                    position.offset,
                    position.turns,
                    carry.map(|carry| carry.message.as_str()),
                    carry.map_or(0, |carry| carry.depth as i64),
                    carry.is_some_and(|carry| carry.in_key),
                    model::now().to_string()
                ],
            )
            .map_err(|error| format!("cannot save the collection position: {error}"))?;

        Ok(())
    }

    pub fn save_last_run(&self, report: &CollectRunReport) -> Result<(), String> {
        let text = serde_json::to_string(report)
            .map_err(|error| format!("cannot serialize the run report: {error}"))?;
        self.conn
            .execute(
                "INSERT INTO last_run (id, report, delivered, delivery_error)
                 VALUES (1, ?1, 0, NULL)
                 ON CONFLICT (id) DO UPDATE
                 SET report = excluded.report, delivered = 0, delivery_error = NULL",
                [text],
            )
            .map_err(|error| format!("cannot save the run report: {error}"))?;

        Ok(())
    }

    pub fn mark_delivered(&self) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE last_run SET delivered = 1, delivery_error = NULL WHERE id = 1",
                [],
            )
            .map_err(|error| format!("cannot mark the run report delivered: {error}"))?;

        Ok(())
    }

    pub fn mark_undelivered(&self, error: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE last_run SET delivered = 0, delivery_error = ?1 WHERE id = 1",
                [error],
            )
            .map_err(|error| format!("cannot record the report delivery failure: {error}"))?;

        Ok(())
    }

    pub fn undelivered_run(&self) -> Option<(CollectRunReport, Option<String>)> {
        let row: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT report, delivery_error FROM last_run WHERE id = 1 AND delivered = 0",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (text, delivery_error) = row?;
        let report = serde_json::from_str::<CollectRunReport>(&text).ok()?;

        Some((report, delivery_error))
    }

    pub fn cached_header(&self, source: &Path) -> Option<SessionHeader> {
        let text: Option<String> = self
            .conn
            .query_row(
                "SELECT header FROM headers WHERE source = ?1",
                [source.to_string_lossy().as_ref()],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();

        serde_json::from_str(&text?).ok()
    }

    // The header cache is an optimization: a failed write only means the head
    // of that session is scanned again next run.
    pub fn cache_header(&self, source: &Path, header: &SessionHeader) {
        let Ok(text) = serde_json::to_string(header) else {
            return;
        };
        let _ = self.conn.execute(
            "INSERT INTO headers (source, header) VALUES (?1, ?2)
             ON CONFLICT (source) DO UPDATE SET header = excluded.header",
            params![source.to_string_lossy().as_ref(), text],
        );
    }
}

#[derive(Debug)]
pub struct RunLock {
    _file: File,
    path: PathBuf,
}

impl RunLock {
    pub fn acquire(state_dir: &Path) -> Result<RunLock, String> {
        std::fs::create_dir_all(state_dir).map_err(|error| {
            format!(
                "cannot create the state directory {}: {error}",
                state_dir.display()
            )
        })?;
        let path = state_dir.join("collect.lock");
        let file = File::create(&path).map_err(|error| {
            format!(
                "cannot create the collection lock {}: {error}",
                path.display()
            )
        })?;

        match file.try_lock() {
            Ok(()) => Ok(RunLock { _file: file, path }),
            Err(std::fs::TryLockError::WouldBlock) => Err(format!(
                "another ck collect is running (lock {})",
                path.display()
            )),
            Err(std::fs::TryLockError::Error(error)) => {
                Err(format!("cannot lock {}: {error}", path.display()))
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Harness;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn position(offset: i64, turns: i64, carry: Option<Carry>) -> Position {
        Position {
            offset,
            turns,
            carry,
        }
    }

    fn header(native_id: &str) -> SessionHeader {
        SessionHeader {
            harness: Harness::Claude,
            native_id: native_id.to_string(),
            parent: None,
            cwd: "/work/widgets".to_string(),
            started_at: at("2026-12-01T10:00:00Z"),
            version: Some("2.1.337".to_string()),
            repo_hint: None,
            child: false,
        }
    }

    #[test]
    fn setup_at_is_recorded_once() {
        let mut state = CollectState::open_in_memory().unwrap();
        assert_eq!(state.setup_at(), None);

        let first = at("2026-12-01T10:00:00Z");
        let second = at("2026-12-02T10:00:00Z");

        assert_eq!(state.record_setup(first), Ok(first));
        assert_eq!(state.record_setup(second), Ok(first));
        assert_eq!(state.setup_at(), Some(first));
    }

    #[test]
    fn failed_setup_write_is_an_error() {
        let mut state = CollectState::open_in_memory().unwrap();
        state.conn.execute_batch("DROP TABLE setup").unwrap();

        let error = state.record_setup(at("2026-12-01T10:00:00Z")).unwrap_err();

        assert!(error.contains("cannot save the setup time"), "{error}");
    }

    #[test]
    fn positions_round_trip() {
        let state = CollectState::open_in_memory().unwrap();

        assert_eq!(state.position(Harness::Claude, "s1"), None);
        assert_eq!(
            Position::start(Harness::Claude),
            position(0, 0, None),
            "a file starts at offset 0"
        );
        assert_eq!(
            Position::start(Harness::Opencode),
            position(-1, 0, None),
            "an OpenCode session starts before its first message"
        );

        let plain = position(120, 3, None);
        let depth = position(
            240,
            5,
            Some(Carry {
                message: "m1".to_string(),
                depth: 1,
                in_key: false,
            }),
        );
        let key = position(
            360,
            6,
            Some(Carry {
                message: "m2".to_string(),
                depth: 0,
                in_key: true,
            }),
        );

        state.save_position(Harness::Claude, "s1", &plain).unwrap();
        state.save_position(Harness::Codex, "c1", &depth).unwrap();
        state.save_position(Harness::Omp, "o1", &key).unwrap();

        assert_eq!(state.position(Harness::Claude, "s1"), Some(plain));
        assert_eq!(state.position(Harness::Codex, "c1"), Some(depth));
        assert_eq!(state.position(Harness::Omp, "o1"), Some(key));
        assert_eq!(state.position(Harness::Opencode, "x"), None);
    }

    #[test]
    fn header_cache_round_trips() {
        let state = CollectState::open_in_memory().unwrap();
        let path = std::path::Path::new("/tmp/session.jsonl");

        assert_eq!(state.cached_header(path), None);

        let mut cached = header("s1");
        cached.parent = Some("root".to_string());
        cached.repo_hint = Some("github.com/acme/widgets".to_string());
        cached.child = true;
        state.cache_header(path, &cached);

        assert_eq!(state.cached_header(path), Some(cached));
    }

    #[test]
    fn second_lock_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("state");

        let first = RunLock::acquire(&dir).unwrap();
        let error = RunLock::acquire(&dir).unwrap_err();
        assert!(error.contains("another ck collect is running"), "{error}");

        drop(first);
        RunLock::acquire(&dir).unwrap();
    }

    #[test]
    fn state_file_migrates_once() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("collect.db");
        let setup = at("2026-12-01T10:00:00Z");
        {
            let mut state = CollectState::open(&path).unwrap();
            state.record_setup(setup).unwrap();
            state
                .save_position(
                    Harness::Claude,
                    "s1",
                    &position(
                        120,
                        3,
                        Some(Carry {
                            message: "m1".to_string(),
                            depth: 1,
                            in_key: false,
                        }),
                    ),
                )
                .unwrap();
        }

        let state = CollectState::open(&path).unwrap();

        assert_eq!(state.setup_at(), Some(setup));
        assert_eq!(
            state.position(Harness::Claude, "s1"),
            Some(position(
                120,
                3,
                Some(Carry {
                    message: "m1".to_string(),
                    depth: 1,
                    in_key: false,
                })
            ))
        );
        let version: i64 = state
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, STATE_MIGRATIONS.len() as i64);
    }
}
