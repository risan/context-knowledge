use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};

use crate::embedding::index::IndexChange;
use crate::embedding::{Embedding, Semantic, panic_message, record_text};
use crate::model::Status;
use crate::store::{Store, StoreError};

pub struct EmbedItem {
    pub id: String,
    /// `None` when the record no longer exists.
    pub text: Option<String>,
}

pub struct Applied {
    pub changes: Vec<IndexChange>,
    pub kept: usize,
}

pub enum EmbedRun {
    NoEmbedder,
    Applied { read: usize, kept: usize },
    Panicked(String),
}

struct CurrentText {
    scope: String,
    status: Status,
    valid_until: Option<Timestamp>,
    text: String,
}

impl Store {
    pub fn queue_missing_vectors(&mut self, model_id: &str) -> Result<i64, StoreError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO embed_queue (record_id)
             SELECT r.id FROM records r
             WHERE NOT EXISTS (SELECT 1 FROM record_vectors v
                               WHERE v.record_id = r.id AND v.model = ?1)",
            params![model_id],
        )?;

        Ok(self.conn.changes() as i64)
    }

    pub fn load_vectors(
        &mut self,
        model_id: &str,
        dims: usize,
    ) -> Result<crate::embedding::VectorIndex, StoreError> {
        let mut index = crate::embedding::VectorIndex::new(dims);
        let mut statement = self.conn.prepare(
            "SELECT v.record_id, r.scope, r.status, r.valid_until, v.scale, v.vector
             FROM record_vectors v JOIN records r ON r.id = v.record_id
             WHERE v.model = ?1 AND v.dims = ?2",
        )?;
        let rows = statement.query_map(params![model_id, dims as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, f64>(4)?,
                row.get::<_, Vec<u8>>(5)?,
            ))
        })?;
        let mut wrong_length = Vec::new();
        for row in rows {
            let (id, scope, status, valid_until, scale, blob) = row?;
            let status = Status::parse(&status)
                .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;
            let valid_until = match valid_until {
                Some(text) => Some(text.parse::<Timestamp>().map_err(|error| {
                    StoreError::Data(format!("invalid valid_until {text:?}: {error}"))
                })?),
                None => None,
            };
            match Embedding::from_blob(&blob, scale as f32, dims) {
                Some(embedding) => index.upsert(&id, &scope, status, valid_until, &embedding),
                None => wrong_length.push(id),
            }
        }
        drop(statement);
        for id in wrong_length {
            self.conn.execute(
                "INSERT OR IGNORE INTO embed_queue (record_id) VALUES (?1)",
                params![id],
            )?;
        }

        Ok(index)
    }

    pub fn read_embed_batch(&self, limit: usize) -> Result<Vec<EmbedItem>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT q.record_id, f.title, f.aliases, f.body
             FROM embed_queue q
             LEFT JOIN records r ON r.id = q.record_id
             LEFT JOIN records_fts f ON f.rowid = r.seq
             ORDER BY q.record_id
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut items = Vec::new();
        for row in rows {
            let (id, title, aliases, body) = row?;
            let text = match (title, aliases, body) {
                (Some(title), Some(aliases), Some(body)) => {
                    Some(record_text(&title, &aliases, &body))
                }
                _ => None,
            };
            items.push(EmbedItem { id, text });
        }

        Ok(items)
    }

    pub fn apply_embedded(
        &mut self,
        model_id: &str,
        dims: usize,
        items: &[(EmbedItem, Option<Embedding>)],
        now: Timestamp,
    ) -> Result<Applied, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let mut applied = Applied {
            changes: Vec::new(),
            kept: 0,
        };
        for (item, embedding) in items {
            let current = current_text(&transaction, &item.id)?;
            let Some(current) = current else {
                transaction.execute(
                    "DELETE FROM record_vectors WHERE record_id = ?1",
                    params![item.id],
                )?;
                transaction.execute(
                    "DELETE FROM embed_queue WHERE record_id = ?1",
                    params![item.id],
                )?;
                applied.changes.push(IndexChange::Remove(item.id.clone()));
                continue;
            };
            if item.text.as_deref() != Some(current.text.as_str()) {
                applied.kept += 1;
                continue;
            }
            match embedding {
                Some(embedding) if embedding.values.len() == dims => {
                    transaction.execute(
                        "INSERT INTO record_vectors
                         (record_id, model, dims, scale, vector, embedded_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT(record_id) DO UPDATE SET
                             model = excluded.model,
                             dims = excluded.dims,
                             scale = excluded.scale,
                             vector = excluded.vector,
                             embedded_at = excluded.embedded_at",
                        params![
                            item.id,
                            model_id,
                            dims as i64,
                            f64::from(embedding.scale),
                            embedding.to_blob(),
                            now.to_string()
                        ],
                    )?;
                    transaction.execute(
                        "DELETE FROM embed_queue WHERE record_id = ?1",
                        params![item.id],
                    )?;
                    applied.changes.push(IndexChange::Upsert {
                        id: item.id.clone(),
                        scope: current.scope,
                        status: current.status,
                        valid_until: current.valid_until,
                        embedding: embedding.clone(),
                    });
                }
                _ => {
                    transaction.execute(
                        "DELETE FROM record_vectors WHERE record_id = ?1",
                        params![item.id],
                    )?;
                    transaction.execute(
                        "DELETE FROM embed_queue WHERE record_id = ?1",
                        params![item.id],
                    )?;
                    applied.changes.push(IndexChange::Remove(item.id.clone()));
                }
            }
        }
        transaction.commit()?;

        Ok(applied)
    }

    pub fn embed_pending(
        &mut self,
        semantic: &Semantic,
        limit: usize,
    ) -> Result<EmbedRun, StoreError> {
        let Some(embedder) = semantic.embedder() else {
            return Ok(EmbedRun::NoEmbedder);
        };
        let items = self.read_embed_batch(limit)?;
        let read = items.len();
        let mut embedded = Vec::with_capacity(read);
        for item in items {
            let Some(text) = &item.text else {
                embedded.push((item, None));
                continue;
            };
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| embedder.embed(text)));
            match result {
                Ok(embedding) => embedded.push((item, embedding)),
                Err(payload) => {
                    let message =
                        format!("embedding panicked: {}", panic_message(payload.as_ref()));
                    semantic.set_state(crate::embedding::EngineState::Failed(message.clone()));

                    return Ok(EmbedRun::Panicked(message));
                }
            }
        }
        // The queue rows go before the vectors reach the index, so hold the
        // apply guard across both: a judge that checks only the queue must
        // still see the index as behind.
        let applying = semantic.applying();
        let applied = self.apply_embedded(
            embedder.model_id(),
            embedder.dims(),
            &embedded,
            crate::model::now(),
        )?;
        semantic.apply(&applied.changes);
        drop(applying);

        Ok(EmbedRun::Applied {
            read,
            kept: applied.kept,
        })
    }

    pub fn embedding_pending(&self) -> Result<i64, StoreError> {
        let count = self
            .conn
            .query_row("SELECT COUNT(*) FROM embed_queue", [], |row| row.get(0))?;

        Ok(count)
    }
}

fn current_text(conn: &rusqlite::Connection, id: &str) -> Result<Option<CurrentText>, StoreError> {
    let row = conn
        .query_row(
            "SELECT r.scope, r.status, r.valid_until, f.title, f.aliases, f.body
             FROM records r JOIN records_fts f ON f.rowid = r.seq
             WHERE r.id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((scope, status, valid_until, title, aliases, body)) = row else {
        return Ok(None);
    };
    let status = Status::parse(&status)
        .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;
    let valid_until =
        match valid_until {
            Some(text) => Some(text.parse::<Timestamp>().map_err(|error| {
                StoreError::Data(format!("invalid valid_until {text:?}: {error}"))
            })?),
            None => None,
        };

    Ok(Some(CurrentText {
        scope,
        status,
        valid_until,
        text: record_text(&title, &aliases, &body),
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::embedding::test_hash::TestHash;
    use crate::embedding::{Embedder, EngineState, QueryVector, Semantic};
    use crate::model::{Action, Change, RecordContent, RecordState, Source, Status};
    use crate::store::StoredRecord;
    use crate::store::portable::RecordHistory;

    fn test_hash() -> Arc<TestHash> {
        Arc::new(TestHash::new(&[]))
    }

    fn content(title: &str, body: &str) -> RecordContent {
        RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn change() -> Change {
        Change {
            action: Action::Add,
            device: Some("dev".to_string()),
            restored_from: None,
        }
    }

    fn create(store: &mut Store, title: &str, body: &str) -> StoredRecord {
        store
            .create_record(
                RecordState::new_from_client(content(title, body), "dev", crate::model::now()),
                &change(),
            )
            .unwrap()
    }

    fn with_semantic(store: &mut Store, embedder: Arc<dyn Embedder>) -> Arc<Semantic> {
        let semantic = Semantic::with_embedder(embedder);
        store.set_semantic(Arc::clone(&semantic));

        semantic
    }

    fn drain(store: &mut Store, semantic: &Semantic) {
        loop {
            match store.embed_pending(semantic, 256).unwrap() {
                EmbedRun::Applied { read: 0, .. } => break,
                EmbedRun::Applied { .. } => continue,
                EmbedRun::NoEmbedder => panic!("no embedder"),
                EmbedRun::Panicked(message) => panic!("embedding panicked: {message}"),
            }
        }
    }

    fn vector_rows(store: &Store, id: &str) -> i64 {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM record_vectors WHERE record_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn every_record_write_queues_its_record() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Deploy notes", "deploy on monday");
        assert_eq!(store.embedding_pending().unwrap(), 1);

        let mut state = record.state.clone();
        state.content.body = "deploy on tuesday".to_string();
        store
            .write_version(&record.id, record.version, state, &change())
            .unwrap();
        assert_eq!(store.embedding_pending().unwrap(), 1);

        let head = store.get_record(&record.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.status = Status::Confirmed;
        store
            .write_version(&record.id, head.version, state, &change())
            .unwrap();
        assert_eq!(store.embedding_pending().unwrap(), 1);

        let head = store.get_record(&record.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.status = Status::Archived;
        store
            .write_version(&record.id, head.version, state, &change())
            .unwrap();
        assert_eq!(store.embedding_pending().unwrap(), 1);
    }

    #[test]
    fn migration_queues_existing_records() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let conn = crate::store::open_file(&path).unwrap();
        crate::store::run_migrations(&conn, &crate::store::schema::MIGRATIONS[..3]).unwrap();
        conn.execute(
            "INSERT INTO records
             (id, version, kind, title, title_norm, scope, status, created_at, updated_at)
             VALUES ('aaaaaaaaaa', 1, 'fact', 'Old', 'old', 'global', 'unverified',
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        crate::store::run_migrations(&conn, crate::store::schema::MIGRATIONS).unwrap();

        let queued: i64 = conn
            .query_row("SELECT COUNT(*) FROM embed_queue", [], |row| row.get(0))
            .unwrap();
        assert_eq!(queued, 1);
    }

    #[test]
    fn embed_pending_stores_vectors_and_clears_the_queue() {
        let mut store = Store::open_in_memory().unwrap();
        let a = create(&mut store, "Deploy notes", "deploy on monday");
        let b = create(&mut store, "Billing batch", "nightly at two");
        let semantic = with_semantic(&mut store, test_hash());

        drain(&mut store, &semantic);

        assert_eq!(store.embedding_pending().unwrap(), 0);
        assert_eq!(vector_rows(&store, &a.id), 1);
        assert_eq!(vector_rows(&store, &b.id), 1);
        assert_eq!(semantic.indexed(), 2);
        let model: String = store
            .conn
            .query_row("SELECT model FROM record_vectors LIMIT 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(model.starts_with("test-hash/"), "{model}");
    }

    #[test]
    fn text_changed_while_embedding_keeps_the_row() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Deploy notes", "deploy on monday");
        let semantic = with_semantic(&mut store, test_hash());
        let embedder = semantic.embedder().unwrap();
        let items = store.read_embed_batch(10).unwrap();
        let old_embedding = embedder.embed(items[0].text.as_ref().unwrap()).unwrap();

        let head = store.get_record(&record.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.content.body = "deploy on friday".to_string();
        store
            .write_version(&record.id, head.version, state, &change())
            .unwrap();

        let applied = store
            .apply_embedded(
                embedder.model_id(),
                embedder.dims(),
                &[(
                    EmbedItem {
                        id: items[0].id.clone(),
                        text: items[0].text.clone(),
                    },
                    Some(old_embedding),
                )],
                crate::model::now(),
            )
            .unwrap();
        assert_eq!(applied.kept, 1);
        assert_eq!(vector_rows(&store, &record.id), 0);
        assert_eq!(store.embedding_pending().unwrap(), 1);

        drain(&mut store, &semantic);
        assert_eq!(vector_rows(&store, &record.id), 1);
        assert_eq!(store.embedding_pending().unwrap(), 0);
    }

    #[test]
    fn background_panic_keeps_vectors_and_queue() {
        let mut store = Store::open_in_memory().unwrap();
        let a = create(&mut store, "Deploy notes", "deploy on monday");
        create(&mut store, "Billing batch", "nightly at two");
        let semantic = with_semantic(&mut store, Arc::new(crate::embedding::PanickingEmbedder));
        drain(&mut store, &semantic);
        assert_eq!(semantic.indexed(), 2);

        let head = store.get_record(&a.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.content.body = "boom text".to_string();
        store
            .write_version(&a.id, head.version, state, &change())
            .unwrap();

        match store.embed_pending(&semantic, 256).unwrap() {
            // The error, never the record's text (it ends up on the server's stderr).
            EmbedRun::Panicked(message) => assert_eq!(message, "embedding panicked: boom text"),
            _ => panic!("expected a panic"),
        }
        assert_eq!(vector_rows(&store, &a.id), 1);
        assert_eq!(store.embedding_pending().unwrap(), 1);
        assert_eq!(semantic.indexed(), 2);
        assert!(matches!(
            semantic.state(),
            EngineState::Failed(message) if message.contains("embedding panicked")
        ));
    }

    #[test]
    fn previous_binary_refuses_the_migrated_store() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        drop(Store::open(&path).unwrap());
        let conn = crate::store::open_file(&path).unwrap();
        let previous =
            &crate::store::schema::MIGRATIONS[..crate::store::schema::MIGRATIONS.len() - 1];

        let error = crate::store::run_migrations(&conn, previous).unwrap_err();

        assert!(
            error.to_string().contains("is newer than this ck"),
            "{error}"
        );
        let foreign_keys: i64 = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(foreign_keys, 1);
    }

    #[test]
    fn status_change_refreshes_index_metadata() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Deploy notes", "deploy on monday");
        let semantic = with_semantic(&mut store, test_hash());
        drain(&mut store, &semantic);

        let head = store.get_record(&record.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.status = Status::Archived;
        store
            .write_version(&record.id, head.version, state, &change())
            .unwrap();
        drain(&mut store, &semantic);

        let QueryVector::Vector(query) = semantic.query("Deploy notes\ndeploy on monday") else {
            panic!("no query vector");
        };
        let found = semantic.nearest(&query, 5, &|_, status, _| status == Status::Archived);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, record.id);
    }

    fn history(id: &str, title: &str, body: &str) -> RecordHistory {
        let at: Timestamp = "2026-03-01T09:00:00Z".parse().unwrap();
        let content = content(title, body).normalize().unwrap();
        let state = RecordState {
            content,
            status: Status::Unverified,
            sources: vec![Source::Owner {
                note: Some("test".to_string()),
                added_at: at,
            }],
            links: Vec::new(),
        };

        RecordHistory {
            id: id.to_string(),
            created_at: at,
            versions: vec![StoredRecord {
                id: id.to_string(),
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
        }
    }

    #[test]
    fn removed_record_leaves_table_and_index() {
        let mut store = Store::open_in_memory().unwrap();
        let old = create(&mut store, "Deploy notes", "deploy on monday");
        let semantic = with_semantic(&mut store, test_hash());
        drain(&mut store, &semantic);
        assert_eq!(semantic.indexed(), 1);

        store
            .import_histories(
                [Ok(history("bbbbbbbbbb", "Billing batch", "nightly at two"))],
                true,
            )
            .unwrap();
        assert_eq!(vector_rows(&store, &old.id), 0);
        drain(&mut store, &semantic);

        assert_eq!(semantic.indexed(), 1);
        let QueryVector::Vector(query) = semantic.query("Deploy notes\ndeploy on monday") else {
            panic!("no query vector");
        };
        let found = semantic.nearest(&query, 10, &|_, _, _| true);
        assert!(found.iter().all(|(id, _)| *id != old.id), "{found:?}");
    }

    #[test]
    fn replace_import_queues_imported_records() {
        let mut store = Store::open_in_memory().unwrap();
        let old = create(&mut store, "Deploy notes", "deploy on monday");
        let semantic = with_semantic(&mut store, test_hash());
        drain(&mut store, &semantic);
        store
            .conn
            .execute(
                "INSERT INTO record_usage (record_id, first_used_at, last_used_at)
                 VALUES (?1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                params![old.id],
            )
            .unwrap();

        store
            .import_histories(
                [
                    Ok(history("bbbbbbbbbb", "Billing batch", "nightly at two")),
                    Ok(history("cccccccccc", "Cache notes", "redis warms up")),
                ],
                true,
            )
            .unwrap();

        let queued: Vec<String> = {
            let mut statement = store
                .conn
                .prepare("SELECT record_id FROM embed_queue ORDER BY record_id")
                .unwrap();
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap();
            rows.collect::<Result<_, _>>().unwrap()
        };
        let mut expected = vec![
            "bbbbbbbbbb".to_string(),
            "cccccccccc".to_string(),
            old.id.clone(),
        ];
        expected.sort();
        assert_eq!(queued, expected);
        let usage: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM record_usage", [], |row| row.get(0))
            .unwrap();
        assert_eq!(usage, 0);
    }

    #[test]
    fn text_without_tokens_has_no_vector() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "!!!", "???");
        let semantic = with_semantic(&mut store, test_hash());

        drain(&mut store, &semantic);

        assert_eq!(vector_rows(&store, &record.id), 0);
        assert_eq!(store.embedding_pending().unwrap(), 0);
    }

    #[test]
    fn model_change_queues_every_record() {
        let mut store = Store::open_in_memory().unwrap();
        create(&mut store, "Deploy notes", "deploy on monday");
        create(&mut store, "Billing batch", "nightly at two");
        let semantic = with_semantic(&mut store, test_hash());
        drain(&mut store, &semantic);

        assert_eq!(store.queue_missing_vectors("other-model").unwrap(), 2);
        assert!(store.load_vectors("other-model", 1024).unwrap().is_empty());
    }

    #[test]
    fn load_vectors_reads_the_current_model_only() {
        let mut store = Store::open_in_memory().unwrap();
        create(&mut store, "Deploy notes", "deploy on monday");
        create(&mut store, "Billing batch", "nightly at two");
        let first = with_semantic(&mut store, test_hash());
        drain(&mut store, &first);
        let first_id = first.embedder().unwrap().model_id().to_string();

        let second = with_semantic(
            &mut store,
            Arc::new(TestHash::new(&[vec!["x".to_string()]])),
        );
        let second_id = second.embedder().unwrap().model_id().to_string();
        assert_eq!(store.queue_missing_vectors(&second_id).unwrap(), 2);
        drain(&mut store, &second);

        assert!(store.load_vectors(&first_id, 1024).unwrap().is_empty());
        assert_eq!(store.load_vectors(&second_id, 1024).unwrap().len(), 2);
        assert!(
            store
                .load_vectors("missing-model", 1024)
                .unwrap()
                .is_empty()
        );
    }
}
