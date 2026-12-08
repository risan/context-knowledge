//! Consolidation runs, repo checks and schedules.

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jiff::Timestamp;
    use rusqlite::Connection;

    use crate::store::{Store, run_migrations, schema};

    fn user_version(store: &Store) -> i64 {
        store
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn table_count(store: &Store, table: &str) -> i64 {
        store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn insert_job(store: &Store, job_type: &str, state: &str, record: Option<&str>) {
        store
            .conn
            .execute(
                "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at, record_id)
                 VALUES (?1, ?2, '2026-12-01T00:00:00Z', 'gather', '{}',
                         '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', ?3)",
                rusqlite::params![job_type, state, record],
            )
            .unwrap();
    }

    #[test]
    fn previous_schema_upgrades_with_consolidation_tables() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        {
            let conn = Connection::open(&path).unwrap();
            run_migrations(&conn, &schema::MIGRATIONS[..schema::MIGRATIONS.len() - 1]).unwrap();
            conn.execute(
                "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at)
                 VALUES ('extraction', 'done', '2026-12-01T00:00:00Z', 'extract',
                         '{\"next_turn\":1}', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute("UPDATE usage_state SET generation = 3 WHERE id = 1", [])
                .unwrap();
        }

        let store = Store::open(&path).unwrap();

        assert_eq!(user_version(&store), schema::MIGRATIONS.len() as i64);
        for table in [
            "consolidation_runs",
            "consolidation_inputs",
            "consolidation_changes",
            "consolidation_state",
            "schedules",
        ] {
            assert!(table_count(&store, table) <= 1, "{table} has rows");
        }
        assert_eq!(table_count(&store, "consolidation_runs"), 0);
        assert_eq!(table_count(&store, "consolidation_inputs"), 0);
        assert_eq!(table_count(&store, "consolidation_changes"), 0);
        assert_eq!(table_count(&store, "schedules"), 0);

        let (generation, since, expire, settle, unused, superseded): (
            i64,
            String,
            String,
            String,
            String,
            String,
        ) = store
            .conn
            .query_row(
                "SELECT usage_generation, usage_since, expire_after, settle_after,
                        unused_after, superseded_after FROM consolidation_state WHERE id = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(generation, 3);
        let since: Timestamp = since.parse().unwrap();
        let now = Timestamp::now();
        assert!(
            since >= now - Duration::from_secs(5) && since <= now + Duration::from_secs(5),
            "{since} is not within 5 s of {now}"
        );
        for cursor in [expire, settle, unused, superseded] {
            assert_eq!(cursor, "");
        }
        assert_eq!(table_count(&store, "jobs"), 1);
    }

    #[test]
    fn open_consolidation_and_repo_checks_are_unique() {
        let store = Store::open_in_memory().unwrap();

        insert_job(&store, "consolidation", "pending", None);
        let second = store.conn.execute(
            "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at)
             VALUES ('consolidation', 'running', '2026-12-01T00:00:00Z', 'review', '{}',
                     '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
            [],
        );
        assert!(
            second.is_err(),
            "a second open consolidation job was inserted"
        );
        insert_job(&store, "consolidation", "done", None);

        insert_job(&store, "repo_check", "pending", Some("0123456789"));
        let second = store.conn.execute(
            "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at, record_id)
             VALUES ('repo_check', 'pending', '2026-12-01T00:00:00Z', 'gather', '{}',
                     '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', '0123456789')",
            [],
        );
        assert!(
            second.is_err(),
            "a second open repo check on one record was inserted"
        );
        insert_job(&store, "repo_check", "done", Some("0123456789"));
    }
}
