use std::path::Path;
use std::sync::{Mutex, PoisonError};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use super::{BUSY_TIMEOUT, Store, StoreError};

/// A read-only connection of its own for the docs pages, so a slow docs read
/// never waits for, or holds, the shared store lock.
#[derive(Debug)]
pub struct DocsReader {
    conn: Mutex<Connection>,
}

impl DocsReader {
    /// Opens the database file as `Store::open` already left it: migrated and in
    /// WAL mode. It skips `configure`, whose WAL switch and `IMMEDIATE`
    /// transactions are writes.
    pub fn open(path: &Path) -> Result<DocsReader, StoreError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "query_only", true)?;

        Ok(DocsReader {
            conn: Mutex::new(conn),
        })
    }

    /// Runs `work` inside one deferred read transaction: a consistent snapshot.
    pub fn read<T, F>(&self, work: F) -> Result<T, StoreError>
    where
        F: FnOnce(&Connection) -> Result<T, StoreError>,
    {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let _snapshot = Transaction::new_unchecked(&conn, TransactionBehavior::Deferred)?;

        work(&conn)
    }
}

impl Store {
    /// The same snapshot read on the store's own connection, for a server whose
    /// database is in memory and has no second connection to read through.
    pub fn read_in_snapshot<T, F>(&self, work: F) -> Result<T, StoreError>
    where
        F: FnOnce(&Connection) -> Result<T, StoreError>,
    {
        let _snapshot = self.read_snapshot()?;

        work(&self.conn)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::model::{Action, Change, RecordContent, RecordState};
    use crate::store::web::{DocsStatuses, docs_records};

    fn create(store: &mut Store, title: &str) {
        let content = RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: "a body".to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        };

        store
            .create_record(
                RecordState::new_from_client(content, "dev", crate::model::now()),
                &Change {
                    action: Action::Add,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
    }

    fn titles(reader: &DocsReader) -> Vec<String> {
        reader
            .read(|conn| docs_records(conn, "global", DocsStatuses::Default))
            .unwrap()
            .into_iter()
            .map(|record| record.title)
            .collect()
    }

    #[test]
    fn reader_refuses_writes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        create(&mut store, "kept");
        let reader = DocsReader::open(&path).unwrap();

        let error = reader
            .read(|conn| {
                conn.execute("DELETE FROM records", [])?;

                Ok(())
            })
            .unwrap_err();

        assert!(
            error.to_string().to_lowercase().contains("readonly")
                || error.to_string().to_lowercase().contains("read-only"),
            "{error}"
        );
        assert_eq!(store.record_ids().unwrap().len(), 1);
    }

    #[test]
    fn reader_sees_later_commits() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        create(&mut store, "first");
        let reader = DocsReader::open(&path).unwrap();
        assert_eq!(titles(&reader), vec!["first"]);

        create(&mut store, "second");

        let mut seen = titles(&reader);
        seen.sort();
        assert_eq!(seen, vec!["first", "second"]);
    }

    #[test]
    fn reader_reads_while_store_is_busy() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        create(&mut store, "committed");
        let reader = DocsReader::open(&path).unwrap();
        let (open, opened) = mpsc::channel();
        let (finish, finished) = mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let transaction = store.conn.unchecked_transaction().unwrap();
            transaction
                .execute("DELETE FROM records WHERE 0", [])
                .unwrap();
            open.send(()).unwrap();
            let _ = finished.recv_timeout(Duration::from_secs(10));
        });
        opened.recv_timeout(Duration::from_secs(5)).unwrap();

        let started = Instant::now();
        let seen = titles(&reader);
        let elapsed = started.elapsed();
        finish.send(()).unwrap();
        holder.join().unwrap();

        assert_eq!(seen, vec!["committed"]);
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    }

    #[test]
    fn an_in_memory_store_reads_through_its_own_snapshot() {
        let mut store = Store::open_in_memory().unwrap();
        create(&mut store, "in memory");

        let records = store
            .read_in_snapshot(|conn| docs_records(conn, "global", DocsStatuses::Default))
            .unwrap();

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, "in memory");
    }
}
