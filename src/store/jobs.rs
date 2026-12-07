#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use crate::store::Store;
    use crate::store::schema;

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
}
