#[cfg(test)]
mod tests {
    use crate::store::Store;

    #[test]
    fn previous_schema_upgrades_with_web_tables() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        {
            let conn = crate::store::open_file(&path).unwrap();
            let migrations = crate::store::schema::MIGRATIONS;
            crate::store::run_migrations(&conn, &migrations[..migrations.len() - 1]).unwrap();
            conn.execute(
                "INSERT INTO jobs (job_type, state, order_at, step, progress,
                                   attempts, failures, created_at, updated_at)
                 VALUES ('extraction', 'pending', '2026-12-01T00:00:00Z', 'extract', '{}',
                         0, 0, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
                [],
            )
            .unwrap();
        }

        let store = Store::open(&path).unwrap();

        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, crate::store::schema::MIGRATIONS.len() as i64);
        let sessions: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM web_sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sessions, 0);
        let record_id: Option<String> = store
            .conn
            .query_row("SELECT record_id FROM jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(record_id, None);
    }
}
