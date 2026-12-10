use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::api::{CollectRunReport, CollectRunView, SessionCounts, SessionSummary, UploadResponse};
use crate::model::{Author, Harness, Turn};
use crate::store::{Store, StoreError};

#[derive(Clone, Debug)]
pub struct SessionMeta {
    pub harness: Harness,
    pub native_id: String,
    pub parent: Option<String>,
    pub cwd: String,
    pub repo: Option<String>,
    pub started_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredTurn {
    pub seq: i64,
    pub turn: Turn,
}

fn parse_time(text: &str, field: &str) -> Result<Timestamp, StoreError> {
    text.parse()
        .map_err(|_| StoreError::Data(format!("invalid {field} timestamp {text:?}")))
}

fn parse_author(text: &str) -> Result<Author, StoreError> {
    Author::parse(text).ok_or_else(|| StoreError::Data(format!("unknown turn author {text:?}")))
}

fn parse_harness(text: &str) -> Result<Harness, StoreError> {
    Harness::parse(text)
        .ok_or_else(|| StoreError::Data(format!("unknown session harness {text:?}")))
}

fn insert_turns(
    conn: &Connection,
    session_seq: i64,
    current_count: i64,
    first_turn: i64,
    turns: &[Turn],
    now: Timestamp,
) -> Result<i64, StoreError> {
    let mut accepted = 0;
    for (index, turn) in turns.iter().enumerate() {
        let seq = first_turn + index as i64;
        if seq < current_count {
            continue;
        }
        conn.execute(
            "INSERT INTO session_turns (session_seq, seq, author, at, text, uploaded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session_seq,
                seq,
                turn.author.as_str(),
                turn.at.map(|at| at.to_string()),
                turn.text,
                now.to_string()
            ],
        )?;
        accepted += 1;
    }

    Ok(accepted)
}

fn merge_touched(
    conn: &Connection,
    session_seq: i64,
    touched: &[String],
) -> Result<(), StoreError> {
    for repo in touched {
        let ord: i64 = conn.query_row(
            "SELECT COALESCE(MAX(ord) + 1, 0) FROM session_repos WHERE session_seq = ?1",
            [session_seq],
            |row| row.get(0),
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO session_repos (session_seq, repo, ord) VALUES (?1, ?2, ?3)",
            params![session_seq, repo, ord],
        )?;
    }

    Ok(())
}

impl Store {
    pub fn append_turns(
        &mut self,
        device: &str,
        meta: &SessionMeta,
        first_turn: i64,
        turns: &[Turn],
        now: Timestamp,
    ) -> Result<UploadResponse, StoreError> {
        self.append_upload(device, meta, first_turn, turns, &[], now)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_upload(
        &mut self,
        device: &str,
        meta: &SessionMeta,
        first_turn: i64,
        turns: &[Turn],
        touched: &[String],
        now: Timestamp,
    ) -> Result<UploadResponse, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let existing: Option<(i64, i64)> = transaction
            .query_row(
                "SELECT seq, turn_count FROM sessions WHERE harness = ?1 AND native_id = ?2",
                params![meta.harness.as_str(), meta.native_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let Some((session_seq, current_count)) = existing else {
            if turns.is_empty() || first_turn > 0 {
                return Ok(UploadResponse {
                    turn_count: 0,
                    accepted: 0,
                });
            }

            transaction.execute(
                "INSERT INTO sessions
                 (harness, native_id, parent_native_id, device, cwd, repo, started_at,
                  turn_count, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?8)",
                params![
                    meta.harness.as_str(),
                    meta.native_id,
                    meta.parent,
                    device,
                    meta.cwd,
                    meta.repo,
                    meta.started_at.to_string(),
                    now.to_string()
                ],
            )?;
            let session_seq = transaction.last_insert_rowid();
            merge_touched(&transaction, session_seq, touched)?;
            let accepted = insert_turns(&transaction, session_seq, 0, first_turn, turns, now)?;
            let turn_count = first_turn + turns.len() as i64;
            transaction.execute(
                "UPDATE sessions SET turn_count = ?2, updated_at = ?3 WHERE seq = ?1",
                params![session_seq, turn_count, now.to_string()],
            )?;
            transaction.commit()?;

            return Ok(UploadResponse {
                turn_count,
                accepted,
            });
        };

        if first_turn > current_count {
            return Ok(UploadResponse {
                turn_count: current_count,
                accepted: 0,
            });
        }

        merge_touched(&transaction, session_seq, touched)?;
        let accepted = insert_turns(
            &transaction,
            session_seq,
            current_count,
            first_turn,
            turns,
            now,
        )?;
        let turn_count = current_count.max(first_turn + turns.len() as i64);
        if accepted > 0 {
            transaction.execute(
                "UPDATE sessions SET turn_count = ?2, updated_at = ?3 WHERE seq = ?1",
                params![session_seq, turn_count, now.to_string()],
            )?;
        }
        transaction.commit()?;

        Ok(UploadResponse {
            turn_count,
            accepted,
        })
    }

    pub fn touched_repos(
        &self,
        harness: Harness,
        native_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        let session_seq: Option<i64> = self
            .conn
            .query_row(
                "SELECT seq FROM sessions WHERE harness = ?1 AND native_id = ?2",
                params![harness.as_str(), native_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(session_seq) = session_seq else {
            return Ok(Vec::new());
        };
        let mut statement = self
            .conn
            .prepare("SELECT repo FROM session_repos WHERE session_seq = ?1 ORDER BY ord")?;
        let rows = statement.query_map([session_seq], |row| row.get::<_, String>(0))?;

        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn list_sessions(
        &self,
        pending: bool,
        limit: usize,
    ) -> Result<Vec<SessionSummary>, StoreError> {
        let filter = if pending {
            "WHERE turn_count > extracted_turns"
        } else {
            ""
        };
        let mut statement = self.conn.prepare(&format!(
            "SELECT harness, native_id, parent_native_id, device, cwd, repo, started_at,
                    turn_count, extracted_turns, updated_at
             FROM sessions {filter}
             ORDER BY updated_at, seq
             LIMIT ?1"
        ))?;
        let rows = statement.query_map([limit as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;

        let mut sessions = Vec::new();
        for row in rows {
            let (
                harness,
                session,
                parent,
                device,
                cwd,
                repo,
                started_at,
                turn_count,
                extracted_turns,
                updated_at,
            ) = row?;
            sessions.push(SessionSummary {
                harness: parse_harness(&harness)?,
                session,
                parent,
                device,
                cwd,
                repo,
                started_at: parse_time(&started_at, "started_at")?,
                turn_count,
                extracted_turns,
                updated_at: parse_time(&updated_at, "updated_at")?,
            });
        }

        Ok(sessions)
    }

    pub fn session_turns(
        &self,
        harness: Harness,
        native_id: &str,
        from: i64,
    ) -> Result<Option<Vec<StoredTurn>>, StoreError> {
        let session_seq: Option<i64> = self
            .conn
            .query_row(
                "SELECT seq FROM sessions WHERE harness = ?1 AND native_id = ?2",
                params![harness.as_str(), native_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(session_seq) = session_seq else {
            return Ok(None);
        };

        let mut statement = self.conn.prepare(
            "SELECT seq, author, at, text FROM session_turns
             WHERE session_seq = ?1 AND seq >= ?2 ORDER BY seq",
        )?;
        let rows = statement.query_map(params![session_seq, from], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;

        let mut turns = Vec::new();
        for row in rows {
            let (seq, author, at, text) = row?;
            turns.push(StoredTurn {
                seq,
                turn: Turn {
                    author: parse_author(&author)?,
                    at: at.map(|text| parse_time(&text, "turn at")).transpose()?,
                    text,
                },
            });
        }

        Ok(Some(turns))
    }

    pub fn session_counts(&self) -> Result<SessionCounts, StoreError> {
        let mut counts = SessionCounts::default();
        let mut statement = self
            .conn
            .prepare("SELECT harness, COUNT(*) FROM sessions GROUP BY harness")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;

        for row in rows {
            let (harness, count) = row?;
            match parse_harness(&harness)? {
                Harness::Claude => counts.claude = count,
                Harness::Codex => counts.codex = count,
                Harness::Omp => counts.omp = count,
                Harness::Opencode => counts.opencode = count,
                Harness::Agy => counts.agy = count,
            }
            counts.total += count;
        }

        Ok(counts)
    }

    pub fn record_collect_run(
        &mut self,
        device: &str,
        report: &CollectRunReport,
        now: Timestamp,
    ) -> Result<CollectRunView, StoreError> {
        let text = serde_json::to_string(report).map_err(|error| {
            StoreError::Data(format!("cannot serialize the run report: {error}"))
        })?;
        self.conn.execute(
            "INSERT INTO collect_runs (device, report, received_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (device) DO UPDATE
             SET report = excluded.report, received_at = excluded.received_at",
            params![device, text, now.to_string()],
        )?;

        Ok(CollectRunView {
            device: device.to_string(),
            received_at: now,
            report: report.clone(),
        })
    }

    pub fn collect_runs(&self) -> Result<Vec<CollectRunView>, StoreError> {
        let mut statement = self
            .conn
            .prepare("SELECT device, report, received_at FROM collect_runs ORDER BY device")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;

        let mut runs = Vec::new();
        for row in rows {
            let (device, report, received_at) = row?;
            let report = serde_json::from_str::<CollectRunReport>(&report).map_err(|error| {
                StoreError::Data(format!(
                    "invalid run report JSON for device {device} in the database: {error}"
                ))
            })?;
            runs.push(CollectRunView {
                device,
                received_at: parse_time(&received_at, "received_at")?,
                report,
            });
        }

        Ok(runs)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::Timestamp;
    use rusqlite::{Connection, params};

    use super::*;
    use crate::api::{HarnessRunReport, RunResult, SkipCounts};
    use crate::ids;
    use crate::model::Author;
    use crate::store::schema;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn meta(harness: Harness, native_id: &str) -> SessionMeta {
        SessionMeta {
            harness,
            native_id: native_id.to_string(),
            parent: None,
            cwd: "/work/widgets".to_string(),
            repo: Some("github.com/acme/widgets".to_string()),
            started_at: at("2026-12-01T10:00:00Z"),
        }
    }

    fn turns(texts: &[&str]) -> Vec<Turn> {
        texts
            .iter()
            .map(|text| Turn {
                author: Author::User,
                at: Some(at("2026-12-01T10:00:01Z")),
                text: text.to_string(),
            })
            .collect()
    }

    fn report(result: RunResult) -> CollectRunReport {
        CollectRunReport {
            started_at: at("2026-12-01T10:00:00Z"),
            finished_at: at("2026-12-01T10:01:00Z"),
            history: false,
            result,
            harnesses: vec![HarnessRunReport {
                harness: Harness::Claude,
                installed: true,
                sessions: 1,
                turns: 3,
                malformed: 0,
                unknown_format: 0,
                error: None,
            }],
            skipped: SkipCounts::default(),
            unknown_format_sessions: Vec::new(),
            errors: Vec::new(),
            next_run_at: Some(at("2026-12-01T10:15:00Z")),
        }
    }

    fn user_version(store: &Store) -> i64 {
        store
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn append_creates_session_and_numbers_turns() {
        let mut store = Store::open_in_memory().unwrap();
        let mut meta = meta(Harness::Claude, "s1");
        meta.parent = Some("root".to_string());

        let response = store
            .append_turns(
                "laptop",
                &meta,
                0,
                &turns(&["one", "two", "three"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();

        assert_eq!(
            response,
            UploadResponse {
                turn_count: 3,
                accepted: 3
            }
        );

        let stored = store
            .session_turns(Harness::Claude, "s1", 0)
            .unwrap()
            .unwrap();
        assert_eq!(stored.len(), 3);
        assert_eq!(
            stored.iter().map(|stored| stored.seq).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(
            stored
                .iter()
                .map(|stored| stored.turn.text.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "two", "three"]
        );
        assert_eq!(stored[0].turn.author, Author::User);
        assert_eq!(stored[0].turn.at, Some(at("2026-12-01T10:00:01Z")));

        let sessions = store.list_sessions(false, 10).unwrap();
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.device, "laptop");
        assert_eq!(session.parent.as_deref(), Some("root"));
        assert_eq!(session.cwd, "/work/widgets");
        assert_eq!(session.repo.as_deref(), Some("github.com/acme/widgets"));
        assert_eq!(session.started_at, at("2026-12-01T10:00:00Z"));
        assert_eq!(session.turn_count, 3);
        assert_eq!(session.extracted_turns, 0);
    }

    #[test]
    fn resent_turns_are_stored_once() {
        let mut store = Store::open_in_memory().unwrap();
        let meta = meta(Harness::Claude, "s1");
        let turns = turns(&["one", "two", "three"]);

        let first = store
            .append_turns("laptop", &meta, 0, &turns, at("2026-12-01T10:02:00Z"))
            .unwrap();
        let second = store
            .append_turns("laptop", &meta, 0, &turns, at("2026-12-01T10:03:00Z"))
            .unwrap();

        assert_eq!(
            first,
            UploadResponse {
                turn_count: 3,
                accepted: 3
            }
        );
        assert_eq!(
            second,
            UploadResponse {
                turn_count: 3,
                accepted: 0
            }
        );

        let count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM session_turns", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 3);
    }

    #[test]
    fn overlapping_upload_stores_only_new_turns() {
        let mut store = Store::open_in_memory().unwrap();
        let meta = meta(Harness::Claude, "s1");
        store
            .append_turns(
                "laptop",
                &meta,
                0,
                &turns(&["one", "two", "three"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();

        let response = store
            .append_turns(
                "laptop",
                &meta,
                2,
                &turns(&["changed", "four", "five"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();

        assert_eq!(
            response,
            UploadResponse {
                turn_count: 5,
                accepted: 2
            }
        );
        let stored = store
            .session_turns(Harness::Claude, "s1", 0)
            .unwrap()
            .unwrap();
        assert_eq!(stored[2].turn.text, "three");
        assert_eq!(stored[3].turn.text, "four");
        assert_eq!(stored[4].turn.text, "five");
    }

    #[test]
    fn gap_writes_nothing() {
        let mut store = Store::open_in_memory().unwrap();
        let claude = meta(Harness::Claude, "s1");
        store
            .append_turns(
                "laptop",
                &claude,
                0,
                &turns(&["one", "two", "three"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();

        let gap = store
            .append_turns(
                "laptop",
                &claude,
                5,
                &turns(&["far"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();
        assert_eq!(
            gap,
            UploadResponse {
                turn_count: 3,
                accepted: 0
            }
        );

        let new_meta = meta(Harness::Codex, "c1");
        let new_gap = store
            .append_turns(
                "laptop",
                &new_meta,
                4,
                &turns(&["far"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();
        assert_eq!(
            new_gap,
            UploadResponse {
                turn_count: 0,
                accepted: 0
            }
        );
        assert!(store.list_sessions(false, 10).unwrap().len() == 1);

        let empty = store
            .append_turns(
                "laptop",
                &meta(Harness::Omp, "o1"),
                0,
                &[],
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();
        assert_eq!(
            empty,
            UploadResponse {
                turn_count: 0,
                accepted: 0
            }
        );
        assert_eq!(store.list_sessions(false, 10).unwrap().len(), 1);
    }

    #[test]
    fn turn_count_survives_deleted_turns() {
        let mut store = Store::open_in_memory().unwrap();
        let meta = meta(Harness::Claude, "s1");
        store
            .append_turns(
                "laptop",
                &meta,
                0,
                &turns(&["one", "two", "three"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();

        store.conn.execute("DELETE FROM session_turns", []).unwrap();

        let response = store
            .append_turns(
                "laptop",
                &meta,
                3,
                &turns(&["four"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();

        assert_eq!(
            response,
            UploadResponse {
                turn_count: 4,
                accepted: 1
            }
        );
        let stored = store
            .session_turns(Harness::Claude, "s1", 0)
            .unwrap()
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].seq, 3);
        assert_eq!(stored[0].turn.text, "four");
    }

    #[test]
    fn first_upload_metadata_is_kept() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .append_turns(
                "laptop",
                &meta(Harness::Claude, "s1"),
                0,
                &turns(&["one", "two", "three"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();

        let mut other = meta(Harness::Claude, "s1");
        other.cwd = "/work/elsewhere".to_string();
        other.repo = Some("github.com/acme/elsewhere".to_string());
        store
            .append_turns(
                "laptop",
                &other,
                3,
                &turns(&["four", "five", "six"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();

        let sessions = store.list_sessions(false, 10).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].cwd, "/work/widgets");
        assert_eq!(sessions[0].repo.as_deref(), Some("github.com/acme/widgets"));
        assert_eq!(sessions[0].turn_count, 6);
    }

    #[test]
    fn list_sessions_pending_and_all() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .append_turns(
                "laptop",
                &meta(Harness::Claude, "first"),
                0,
                &turns(&["a"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();
        store
            .append_turns(
                "laptop",
                &meta(Harness::Codex, "second"),
                0,
                &turns(&["b", "c"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();
        store
            .conn
            .execute(
                "UPDATE sessions SET extracted_turns = turn_count WHERE native_id = ?1",
                ["first"],
            )
            .unwrap();

        let pending = store.list_sessions(true, 10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].session, "second");

        let all = store.list_sessions(false, 10).unwrap();
        assert_eq!(
            all.iter()
                .map(|session| session.session.as_str())
                .collect::<Vec<_>>(),
            vec!["first", "second"]
        );
    }

    #[test]
    fn session_counts_by_harness() {
        let mut store = Store::open_in_memory().unwrap();
        assert_eq!(
            store.session_counts().unwrap(),
            SessionCounts {
                total: 0,
                claude: 0,
                codex: 0,
                omp: 0,
                opencode: 0,
                agy: 0
            }
        );

        store
            .append_turns(
                "laptop",
                &meta(Harness::Claude, "c"),
                0,
                &turns(&["a"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();
        store
            .append_turns(
                "laptop",
                &meta(Harness::Opencode, "o"),
                0,
                &turns(&["b"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();
        store
            .append_turns(
                "laptop",
                &meta(Harness::Agy, "g"),
                0,
                &turns(&["c"]),
                at("2026-12-01T10:04:00Z"),
            )
            .unwrap();

        assert_eq!(
            store.session_counts().unwrap(),
            SessionCounts {
                total: 3,
                claude: 1,
                codex: 0,
                omp: 0,
                opencode: 1,
                agy: 1
            }
        );
    }

    #[test]
    fn collect_run_is_replaced_per_device() {
        let mut store = Store::open_in_memory().unwrap();
        let first = report(RunResult::Ok);
        let second = report(RunResult::Partial);
        let third = report(RunResult::Failed);

        store
            .record_collect_run("laptop", &first, at("2026-12-01T11:00:00Z"))
            .unwrap();
        store
            .record_collect_run("pc", &second, at("2026-12-01T11:01:00Z"))
            .unwrap();
        store
            .record_collect_run("laptop", &third, at("2026-12-01T11:02:00Z"))
            .unwrap();

        let runs = store.collect_runs().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].device, "laptop");
        assert_eq!(runs[0].report, third);
        assert_eq!(runs[0].received_at, at("2026-12-01T11:02:00Z"));
        assert_eq!(runs[1].device, "pc");
        assert_eq!(runs[1].report, second);

        let json = serde_json::to_string(&runs[0]).unwrap();
        assert_eq!(
            serde_json::from_str::<CollectRunView>(&json).unwrap(),
            runs[0]
        );
    }

    #[test]
    fn version_1_database_upgrades_in_place() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        raw_version_1(&path);

        let mut store = Store::open(&path).unwrap();

        assert_eq!(user_version(&store), schema::MIGRATIONS.len() as i64);
        assert_eq!(
            store.device_for_token("tok").unwrap().as_deref(),
            Some("laptop")
        );
        let response = store
            .append_turns(
                "laptop",
                &meta(Harness::Claude, "s1"),
                0,
                &turns(&["one"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();
        assert_eq!(
            response,
            UploadResponse {
                turn_count: 1,
                accepted: 1
            }
        );
    }

    fn raw_version_1(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(schema::MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO devices (name, token_hash, created_at) VALUES (?1, ?2, ?3)",
            params!["laptop", ids::token_hash("tok"), "2026-12-01T00:00:00Z"],
        )
        .unwrap();
    }

    fn list(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn touched_repos_are_a_union_in_first_accepted_order() {
        let mut store = Store::open_in_memory().unwrap();
        let session = meta(Harness::Claude, "s1");
        store
            .append_upload(
                "laptop",
                &session,
                0,
                &turns(&["one", "two"]),
                &list(&["a", "b"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();
        store
            .append_upload(
                "laptop",
                &session,
                2,
                &turns(&["three"]),
                &list(&["c", "a"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();
        store
            .append_upload(
                "laptop",
                &session,
                3,
                &[],
                &list(&["d"]),
                at("2026-12-01T10:04:00Z"),
            )
            .unwrap();

        assert_eq!(
            store.touched_repos(Harness::Claude, "s1").unwrap(),
            list(&["a", "b", "c", "d"])
        );

        let wide = meta(Harness::Claude, "s2");
        let first: Vec<String> = (0..20)
            .map(|index| format!("github.com/acme/r{index:02}"))
            .collect();
        let second: Vec<String> = (20..40)
            .map(|index| format!("github.com/acme/r{index:02}"))
            .collect();
        store
            .append_upload(
                "laptop",
                &wide,
                0,
                &turns(&["one"]),
                &first,
                at("2026-12-01T10:05:00Z"),
            )
            .unwrap();
        store
            .append_upload(
                "laptop",
                &wide,
                1,
                &turns(&["two"]),
                &second,
                at("2026-12-01T10:06:00Z"),
            )
            .unwrap();
        assert_eq!(
            store.touched_repos(Harness::Claude, "s2").unwrap().len(),
            40
        );
    }

    #[test]
    fn metadata_only_upload_keeps_updated_at() {
        let mut store = Store::open_in_memory().unwrap();
        let meta = meta(Harness::Claude, "s1");
        store
            .append_upload(
                "laptop",
                &meta,
                0,
                &turns(&["one"]),
                &[],
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();
        let before = store.list_sessions(false, 10).unwrap()[0].updated_at;

        let response = store
            .append_upload(
                "laptop",
                &meta,
                1,
                &[],
                &list(&["x"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();

        assert_eq!(
            response,
            UploadResponse {
                turn_count: 1,
                accepted: 0
            }
        );
        assert_eq!(
            store.list_sessions(false, 10).unwrap()[0].updated_at,
            before
        );
        assert_eq!(
            store.touched_repos(Harness::Claude, "s1").unwrap(),
            list(&["x"])
        );

        store
            .append_upload(
                "laptop",
                &meta,
                1,
                &turns(&["two"]),
                &[],
                at("2026-12-01T10:04:00Z"),
            )
            .unwrap();
        assert_eq!(
            store.list_sessions(false, 10).unwrap()[0].updated_at,
            at("2026-12-01T10:04:00Z")
        );
    }

    #[test]
    fn gap_and_unknown_uploads_store_no_touched_repos() {
        let mut store = Store::open_in_memory().unwrap();
        let unknown = meta(Harness::Codex, "c1");
        let response = store
            .append_upload(
                "laptop",
                &unknown,
                0,
                &[],
                &list(&["x"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();

        assert_eq!(
            response,
            UploadResponse {
                turn_count: 0,
                accepted: 0
            }
        );
        assert!(
            store
                .touched_repos(Harness::Codex, "c1")
                .unwrap()
                .is_empty()
        );
        assert!(store.list_sessions(false, 10).unwrap().is_empty());

        let meta = meta(Harness::Claude, "s1");
        store
            .append_upload(
                "laptop",
                &meta,
                0,
                &turns(&["one"]),
                &[],
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();
        let response = store
            .append_upload(
                "laptop",
                &meta,
                5,
                &turns(&["far"]),
                &list(&["x"]),
                at("2026-12-01T10:03:00Z"),
            )
            .unwrap();

        assert_eq!(
            response,
            UploadResponse {
                turn_count: 1,
                accepted: 0
            }
        );
        assert!(
            store
                .touched_repos(Harness::Claude, "s1")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn version_6_database_gains_session_repos() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        raw_version_6(&path);

        let mut store = Store::open(&path).unwrap();

        assert_eq!(user_version(&store), schema::MIGRATIONS.len() as i64);
        let response = store
            .append_upload(
                "laptop",
                &meta(Harness::Claude, "s1"),
                0,
                &[],
                &list(&["github.com/acme/x"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();
        assert_eq!(
            response,
            UploadResponse {
                turn_count: 0,
                accepted: 0
            }
        );
        assert_eq!(
            store.touched_repos(Harness::Claude, "s1").unwrap(),
            list(&["github.com/acme/x"])
        );
    }

    fn raw_version_6(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(&schema::MIGRATIONS[..6].join("\n"))
            .unwrap();
        conn.pragma_update(None, "user_version", 6).unwrap();
        conn.execute(
            "INSERT INTO sessions
             (harness, native_id, parent_native_id, device, cwd, repo, started_at,
              turn_count, extracted_turns, created_at, updated_at)
             VALUES ('claude', 's1', NULL, 'laptop', '/work/widgets',
                     'github.com/acme/widgets', '2026-12-01T10:00:00Z', 0, 0,
                     '2026-12-01T10:00:00Z', '2026-12-01T10:00:00Z')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn version_7_database_rebuilds_sessions_keeping_their_rows() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let conn = crate::store::open_file(&path).unwrap();
        crate::store::run_migrations(&conn, &schema::MIGRATIONS[..7]).unwrap();
        conn.execute_batch(
            "INSERT INTO sessions
             (seq, harness, native_id, parent_native_id, device, cwd, repo, started_at,
              turn_count, extracted_turns, created_at, updated_at)
             VALUES (1, 'claude', 's1', NULL, 'laptop', '/work', NULL, '2026-12-01T10:00:00Z',
                     2, 2, '2026-12-01T10:00:00Z', '2026-12-01T10:00:00Z'),
                    (2, 'opencode', 's2', NULL, 'laptop', '/work', 'github.com/acme/x',
                     '2026-12-01T10:00:00Z', 1, 0, '2026-12-01T10:00:00Z',
                     '2026-12-01T10:00:00Z');
             INSERT INTO session_turns (session_seq, seq, author, at, text, uploaded_at)
             VALUES (1, 0, 'user', NULL, 'one', '2026-12-01T10:00:00Z'),
                    (1, 1, 'assistant', NULL, 'two', '2026-12-01T10:00:00Z'),
                    (2, 0, 'user', NULL, 'three', '2026-12-01T10:00:00Z');
             INSERT INTO jobs (id, job_type, state, session_seq, from_turn, to_turn, order_at,
                               step, progress, created_at, updated_at)
             VALUES (7, 'extraction', 'done', 1, 0, 2, '2026-12-01T10:00:00Z', 'extract', '{}',
                     '2026-12-01T10:00:00Z', '2026-12-01T10:00:00Z');
             INSERT INTO session_summaries (session_seq, summary, through_turn, record_ids,
                                            job_id, updated_at)
             VALUES (1, 'sum', 2, '[]', 7, '2026-12-01T10:00:00Z');
             INSERT INTO session_repos (session_seq, repo, ord)
             VALUES (2, 'github.com/acme/x', 0);",
        )
        .unwrap();
        drop(conn);

        let mut store = Store::open(&path).unwrap();

        assert_eq!(user_version(&store), schema::MIGRATIONS.len() as i64);
        let count = |sql: &str| -> i64 { store.conn.query_row(sql, [], |row| row.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM sessions"), 2);
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM session_turns t JOIN sessions ON sessions.seq = t.session_seq"
            ),
            3
        );
        assert_eq!(
            count("SELECT COUNT(*) FROM jobs JOIN sessions ON sessions.seq = jobs.session_seq"),
            1
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM session_summaries s JOIN sessions ON sessions.seq = s.session_seq"
            ),
            1
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM session_repos r JOIN sessions ON sessions.seq = r.session_seq"
            ),
            1
        );
        assert_eq!(
            count("SELECT COUNT(*) FROM sqlite_schema WHERE name = 'sessions_updated'"),
            1
        );
        assert_eq!(count("PRAGMA foreign_keys"), 1);
        assert!(
            store
                .conn
                .execute(
                    "INSERT INTO session_turns (session_seq, seq, author, at, text, uploaded_at)
                     VALUES (9, 0, 'user', NULL, 'orphan', '2026-12-01T10:00:00Z')",
                    [],
                )
                .is_err()
        );

        store
            .append_turns(
                "laptop",
                &meta(Harness::Agy, "g1"),
                0,
                &turns(&["agy turn"]),
                at("2026-12-01T10:02:00Z"),
            )
            .unwrap();
        assert_eq!(store.session_counts().unwrap().agy, 1);
        assert_eq!(store.session_counts().unwrap().total, 3);
    }
}
