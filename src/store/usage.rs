use std::collections::BTreeMap;

use jiff::Timestamp;
use rusqlite::params;

use crate::api::{UsageItem, UsageStatus, ZeroResultQuery};
use crate::model::Status;
use crate::store::{Store, StoreError};

pub const ZERO_RESULT_KEEP: i64 = 10_000;

#[derive(Clone)]
pub struct UsageDelta {
    pub generation: i64,
    pub search_hits: i64,
    pub gets: i64,
    pub related_hits: i64,
    pub last_used_at: Timestamp,
}

#[derive(Clone)]
pub struct ZeroResult {
    pub query: String,
    pub repo: Option<String>,
    pub all_repos: bool,
    pub history: bool,
    pub device: String,
    pub at: Timestamp,
}

impl Store {
    pub fn usage_generation(&self) -> Result<i64, StoreError> {
        let generation = self.conn.query_row(
            "SELECT generation FROM usage_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;

        Ok(generation)
    }

    pub fn record_usage(
        &mut self,
        records: &BTreeMap<String, UsageDelta>,
        zero: &[ZeroResult],
    ) -> Result<(), StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let generation: i64 = transaction.query_row(
            "SELECT generation FROM usage_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        for (id, delta) in records {
            if delta.generation != generation {
                continue;
            }
            transaction.execute(
                "INSERT INTO record_usage
                 (record_id, search_hits, gets, related_hits, first_used_at, last_used_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?5
                 WHERE EXISTS (SELECT 1 FROM records WHERE id = ?1)
                 ON CONFLICT(record_id) DO UPDATE SET
                     search_hits = search_hits + excluded.search_hits,
                     gets = gets + excluded.gets,
                     related_hits = related_hits + excluded.related_hits,
                     last_used_at = max(last_used_at, excluded.last_used_at)",
                params![
                    id,
                    delta.search_hits,
                    delta.gets,
                    delta.related_hits,
                    delta.last_used_at.to_string()
                ],
            )?;
        }
        for entry in zero {
            transaction.execute(
                "INSERT INTO zero_result_queries
                 (query, repo, all_repos, history, device, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    entry.query,
                    entry.repo,
                    entry.all_repos as i64,
                    entry.history as i64,
                    entry.device,
                    entry.at.to_string()
                ],
            )?;
        }
        transaction.execute(
            "DELETE FROM zero_result_queries
             WHERE seq <= (SELECT MAX(seq) FROM zero_result_queries) - ?1",
            params![ZERO_RESULT_KEEP],
        )?;
        transaction.commit()?;

        Ok(())
    }

    pub fn usage_status(&self, limit: usize) -> Result<UsageStatus, StoreError> {
        let mut most_used = Vec::new();
        {
            let mut statement = self.conn.prepare(
                "SELECT r.id, r.title, r.status, r.scope, u.search_hits, u.gets,
                        u.related_hits, u.last_used_at, r.created_at
                 FROM record_usage u JOIN records r ON r.id = u.record_id
                 ORDER BY (u.search_hits + u.gets + u.related_hits) DESC,
                          u.last_used_at DESC, r.id
                 LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                ))
            })?;
            for row in rows {
                let (id, title, status, scope, search_hits, gets, related_hits, last, created) =
                    row?;

                most_used.push(usage_item(
                    id,
                    title,
                    &status,
                    scope,
                    search_hits,
                    gets,
                    related_hits,
                    Some(last),
                    created,
                )?);
            }
        }

        let mut unused = Vec::new();
        {
            let mut statement = self.conn.prepare(
                "SELECT r.id, r.title, r.status, r.scope, COALESCE(u.search_hits, 0),
                        COALESCE(u.gets, 0), COALESCE(u.related_hits, 0), u.last_used_at,
                        r.created_at
                 FROM records r LEFT JOIN record_usage u ON u.record_id = r.id
                 WHERE r.status IN ('unverified', 'confirmed', 'conflict')
                 ORDER BY COALESCE(u.last_used_at, r.created_at) ASC, r.id
                 LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                ))
            })?;
            for row in rows {
                let (id, title, status, scope, search_hits, gets, related_hits, last, created) =
                    row?;

                unused.push(usage_item(
                    id,
                    title,
                    &status,
                    scope,
                    search_hits,
                    gets,
                    related_hits,
                    last,
                    created,
                )?);
            }
        }

        let mut zero_result_queries = Vec::new();
        {
            let mut statement = self.conn.prepare(
                "SELECT query, repo, all_repos, history, device, at
                 FROM zero_result_queries ORDER BY seq DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (query, repo, all_repos, history, device, at) = row?;
                zero_result_queries.push(ZeroResultQuery {
                    query,
                    repo,
                    all_repos: all_repos != 0,
                    history: history != 0,
                    device,
                    at: parse_time(&at, "at")?,
                });
            }
        }

        Ok(UsageStatus {
            most_used,
            unused,
            zero_result_queries,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn usage_item(
    id: String,
    title: String,
    status: &str,
    scope: String,
    search_hits: i64,
    gets: i64,
    related_hits: i64,
    last_used_at: Option<String>,
    created_at: String,
) -> Result<UsageItem, StoreError> {
    let status = Status::parse(status)
        .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;
    let last_used_at = match last_used_at {
        Some(text) => Some(parse_time(&text, "last_used_at")?),
        None => None,
    };

    Ok(UsageItem {
        id,
        title,
        status,
        scope,
        search_hits,
        gets,
        related_hits,
        last_used_at,
        created_at: parse_time(&created_at, "created_at")?,
    })
}

fn parse_time(text: &str, field: &str) -> Result<Timestamp, StoreError> {
    text.parse::<Timestamp>()
        .map_err(|error| StoreError::Data(format!("invalid {field} {text:?}: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Change, RecordContent, RecordState};

    fn create(store: &mut Store, title: &str, body: &str) -> crate::store::StoredRecord {
        let content = RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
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
            .unwrap()
    }

    fn delta(generation: i64, search_hits: i64, gets: i64, at: Timestamp) -> UsageDelta {
        UsageDelta {
            generation,
            search_hits,
            gets,
            related_hits: 0,
            last_used_at: at,
        }
    }

    #[test]
    fn usage_accumulates_and_keeps_the_latest_time() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Deploy notes", "deploy");
        let generation = store.usage_generation().unwrap();
        let first: Timestamp = "2026-12-01T10:00:00Z".parse().unwrap();
        let second: Timestamp = "2026-12-02T10:00:00Z".parse().unwrap();

        store
            .record_usage(
                &BTreeMap::from([(record.id.clone(), delta(generation, 1, 0, first))]),
                &[],
            )
            .unwrap();
        store
            .record_usage(
                &BTreeMap::from([(record.id.clone(), delta(generation, 1, 1, second))]),
                &[],
            )
            .unwrap();

        let status = store.usage_status(5).unwrap();
        let item = &status.most_used[0];
        assert_eq!(item.search_hits, 2);
        assert_eq!(item.gets, 1);
        assert_eq!(item.last_used_at, Some(second));
    }

    #[test]
    fn usage_of_a_missing_record_is_skipped() {
        let mut store = Store::open_in_memory().unwrap();
        let generation = store.usage_generation().unwrap();

        store
            .record_usage(
                &BTreeMap::from([(
                    "missing-id".to_string(),
                    delta(generation, 1, 0, "2026-12-01T10:00:00Z".parse().unwrap()),
                )]),
                &[],
            )
            .unwrap();

        assert!(store.usage_status(5).unwrap().most_used.is_empty());
    }

    fn zero(query: &str) -> ZeroResult {
        ZeroResult {
            query: query.to_string(),
            repo: None,
            all_repos: false,
            history: false,
            device: "dev".to_string(),
            at: "2026-12-01T10:00:00Z".parse().unwrap(),
        }
    }

    #[test]
    fn zero_results_keep_the_newest_10000() {
        let mut store = Store::open_in_memory().unwrap();
        let zeros: Vec<ZeroResult> = (0..10_005)
            .map(|index| zero(&format!("q{index}")))
            .collect();

        store.record_usage(&BTreeMap::new(), &zeros).unwrap();

        let count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM zero_result_queries", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 10_000);
        let oldest: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM zero_result_queries WHERE query IN ('q0', 'q1', 'q2', 'q3', 'q4')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(oldest, 0);
        let newest = store.usage_status(1).unwrap().zero_result_queries;
        assert_eq!(newest[0].query, "q10004");
    }

    #[test]
    fn usage_status_orders_most_used_and_unused() {
        let mut store = Store::open_in_memory().unwrap();
        let used = create(&mut store, "Used notes", "deploy");
        let unused = create(&mut store, "Unused notes", "billing");
        let old = create(&mut store, "Old unused", "cache");
        let archived = create(&mut store, "Archived", "archive");
        let mut state = archived.state.clone();
        state.status = Status::Archived;
        store
            .write_version(
                &archived.id,
                archived.version,
                state,
                &Change {
                    action: Action::Edit,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        let generation = store.usage_generation().unwrap();
        store
            .record_usage(
                &BTreeMap::from([(
                    used.id.clone(),
                    delta(generation, 2, 1, "2027-12-02T10:00:00Z".parse().unwrap()),
                )]),
                &[],
            )
            .unwrap();

        let status = store.usage_status(10).unwrap();

        assert_eq!(status.most_used[0].id, used.id);
        let unused_ids: Vec<&String> = status.unused.iter().map(|item| &item.id).collect();
        assert!(unused_ids.contains(&&unused.id));
        assert!(unused_ids.contains(&&old.id));
        assert!(!unused_ids.contains(&&archived.id));
        let position = |id: &str| status.unused.iter().position(|item| item.id == id).unwrap();
        assert!(position(&unused.id) < position(&used.id));
    }

    #[test]
    fn replace_import_resets_usage() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Deploy notes", "deploy");
        let generation = store.usage_generation().unwrap();
        store
            .record_usage(
                &BTreeMap::from([(
                    record.id.clone(),
                    delta(generation, 1, 0, "2026-12-01T10:00:00Z".parse().unwrap()),
                )]),
                &[],
            )
            .unwrap();

        let at: Timestamp = "2026-03-01T09:00:00Z".parse().unwrap();
        let content = RecordContent {
            kind: "fact".to_string(),
            title: "Deploy notes".to_string(),
            body: "deploy again".to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        };
        let state = RecordState {
            content: content.normalize().unwrap(),
            status: Status::Unverified,
            sources: Vec::new(),
            links: Vec::new(),
        };
        let history = crate::store::portable::RecordHistory {
            id: record.id.clone(),
            created_at: at,
            versions: vec![crate::store::StoredRecord {
                id: record.id.clone(),
                version: 1,
                current_version: 1,
                state,
                created_at: at,
                updated_at: at,
                change: Change {
                    action: Action::Add,
                    device: None,
                    restored_from: None,
                },
            }],
        };

        store.import_histories([Ok(history)], true).unwrap();

        assert_eq!(store.usage_generation().unwrap(), generation + 1);
        assert!(store.usage_status(5).unwrap().most_used.is_empty());
    }

    #[test]
    fn counts_from_before_a_replace_are_dropped() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Deploy notes", "deploy");
        let generation = store.usage_generation().unwrap();
        let at: Timestamp = "2026-03-01T09:00:00Z".parse().unwrap();
        let content = RecordContent {
            kind: "fact".to_string(),
            title: "Deploy notes".to_string(),
            body: "deploy again".to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        };
        let state = RecordState {
            content: content.normalize().unwrap(),
            status: Status::Unverified,
            sources: Vec::new(),
            links: Vec::new(),
        };
        store
            .import_histories(
                [Ok(crate::store::portable::RecordHistory {
                    id: record.id.clone(),
                    created_at: at,
                    versions: vec![crate::store::StoredRecord {
                        id: record.id.clone(),
                        version: 1,
                        current_version: 1,
                        state,
                        created_at: at,
                        updated_at: at,
                        change: Change {
                            action: Action::Add,
                            device: None,
                            restored_from: None,
                        },
                    }],
                })],
                true,
            )
            .unwrap();

        store
            .record_usage(
                &BTreeMap::from([(
                    record.id.clone(),
                    delta(generation, 1, 0, "2026-12-01T10:00:00Z".parse().unwrap()),
                )]),
                &[],
            )
            .unwrap();
        assert!(store.usage_status(5).unwrap().most_used.is_empty());

        let current = store.usage_generation().unwrap();
        store
            .record_usage(
                &BTreeMap::from([(
                    record.id.clone(),
                    delta(current, 1, 0, "2026-12-01T10:00:00Z".parse().unwrap()),
                )]),
                &[],
            )
            .unwrap();
        assert_eq!(store.usage_status(5).unwrap().most_used[0].search_hits, 1);
    }
}
