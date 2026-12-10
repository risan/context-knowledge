use std::collections::HashSet;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;

use crate::api::{
    ConflictSide, Direction, LinkView, RecordCounts, RecordView, RelatedItem, UpdatedBy,
};
use crate::ids;
use crate::model::{
    self, Action, CONFLICTS_WITH, Change, Link, RecordContent, RecordState, Source, Status,
};
use crate::store::{Store, StoreError, StoredRecord, WriteResult};

struct HeadRow {
    seq: i64,
    id: String,
    version: i64,
    created_at: String,
}

struct VersionRow {
    kind: String,
    title: String,
    body: String,
    aliases: String,
    scope: String,
    status: String,
    valid_from: Option<String>,
    valid_until: Option<String>,
    sources: String,
    links: String,
    created_at: String,
    device: Option<String>,
    action: String,
    restored_from: Option<i64>,
}

pub(super) fn parse_time(text: &str, field: &str) -> Result<Timestamp, StoreError> {
    text.parse()
        .map_err(|_| StoreError::Data(format!("invalid {field} timestamp {text:?}")))
}

pub(super) fn parse_optional_time(
    text: Option<String>,
    field: &str,
) -> Result<Option<Timestamp>, StoreError> {
    text.map(|value| parse_time(&value, field)).transpose()
}

fn parse_json<T: DeserializeOwned>(text: &str, field: &str) -> Result<T, StoreError> {
    serde_json::from_str(text)
        .map_err(|error| StoreError::Data(format!("invalid {field} JSON in the database: {error}")))
}

fn head_row(conn: &Connection, id: &str) -> Result<Option<HeadRow>, StoreError> {
    let head = conn
        .query_row(
            "SELECT seq, id, version, created_at FROM records WHERE id = ?1",
            [id],
            |row| {
                Ok(HeadRow {
                    seq: row.get(0)?,
                    id: row.get(1)?,
                    version: row.get(2)?,
                    created_at: row.get(3)?,
                })
            },
        )
        .optional()?;

    Ok(head)
}

fn version_row(
    conn: &Connection,
    id: &str,
    version: i64,
) -> Result<Option<VersionRow>, StoreError> {
    let row = conn
        .query_row(
            "SELECT kind, title, body, aliases, scope, status, valid_from, valid_until, sources, links, created_at, device, action, restored_from
             FROM record_versions WHERE record_id = ?1 AND version = ?2",
            params![id, version],
            |row| {
                Ok(VersionRow {
                    kind: row.get(0)?,
                    title: row.get(1)?,
                    body: row.get(2)?,
                    aliases: row.get(3)?,
                    scope: row.get(4)?,
                    status: row.get(5)?,
                    valid_from: row.get(6)?,
                    valid_until: row.get(7)?,
                    sources: row.get(8)?,
                    links: row.get(9)?,
                    created_at: row.get(10)?,
                    device: row.get(11)?,
                    action: row.get(12)?,
                    restored_from: row.get(13)?,
                })
            },
        )
        .optional()?;

    Ok(row)
}

fn stored_record(
    head: &HeadRow,
    version: &VersionRow,
    record_version: i64,
) -> Result<StoredRecord, StoreError> {
    let content = RecordContent {
        kind: version.kind.clone(),
        title: version.title.clone(),
        body: version.body.clone(),
        aliases: parse_json(&version.aliases, "aliases")?,
        scope: version.scope.clone(),
        valid_from: parse_optional_time(version.valid_from.clone(), "valid_from")?,
        valid_until: parse_optional_time(version.valid_until.clone(), "valid_until")?,
    };
    let status = Status::parse(&version.status)
        .ok_or_else(|| StoreError::Data(format!("unknown record status {:?}", version.status)))?;
    let action = Action::parse(&version.action)
        .ok_or_else(|| StoreError::Data(format!("unknown record action {:?}", version.action)))?;

    Ok(StoredRecord {
        id: head.id.clone(),
        version: record_version,
        current_version: head.version,
        state: RecordState {
            content,
            status,
            sources: parse_json::<Vec<Source>>(&version.sources, "sources")?,
            links: parse_json::<Vec<Link>>(&version.links, "links")?,
        },
        created_at: parse_time(&head.created_at, "created_at")?,
        updated_at: parse_time(&version.created_at, "updated_at")?,
        change: Change {
            action,
            device: version.device.clone(),
            restored_from: version.restored_from,
        },
    })
}

pub(crate) fn load_record(
    conn: &Connection,
    id: &str,
    version: Option<i64>,
) -> Result<Option<StoredRecord>, StoreError> {
    let Some(head) = head_row(conn, id)? else {
        return Ok(None);
    };
    let wanted = version.unwrap_or(head.version);
    let Some(row) = version_row(conn, id, wanted)? else {
        return Ok(None);
    };

    stored_record(&head, &row, wanted).map(Some)
}

fn json_column(value: &impl serde::Serialize, field: &str) -> Result<String, StoreError> {
    serde_json::to_string(value)
        .map_err(|error| StoreError::Data(format!("cannot serialize {field}: {error}")))
}

pub(super) fn insert_fts(
    conn: &Connection,
    seq: i64,
    content: &RecordContent,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO records_fts (rowid, title, aliases, body) VALUES (?1, ?2, ?3, ?4)",
        params![seq, content.title, content.aliases.join("\n"), content.body],
    )?;

    Ok(())
}

fn link_type_error(error: String) -> StoreError {
    StoreError::Invalid(error)
}

pub(super) struct Snapshot<'a> {
    pub(super) state: &'a RecordState,
    pub(super) change: &'a Change,
    pub(super) created_at: Timestamp,
}

pub(super) fn insert_version(
    conn: &Connection,
    id: &str,
    version: i64,
    snapshot: &Snapshot<'_>,
) -> Result<(), StoreError> {
    let content = &snapshot.state.content;
    conn.execute(
        "INSERT INTO record_versions
         (record_id, version, kind, title, body, aliases, scope, status, valid_from, valid_until, sources, links, created_at, device, action, restored_from)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            id,
            version,
            content.kind,
            content.title,
            content.body,
            json_column(&content.aliases, "aliases")?,
            content.scope,
            snapshot.state.status.as_str(),
            content.valid_from.map(|value| value.to_string()),
            content.valid_until.map(|value| value.to_string()),
            json_column(&snapshot.state.sources, "sources")?,
            json_column(&snapshot.state.links, "links")?,
            snapshot.created_at.to_string(),
            snapshot.change.device,
            snapshot.change.action.as_str(),
            snapshot.change.restored_from,
        ],
    )?;

    Ok(())
}

fn insert_head(
    conn: &Connection,
    id: &str,
    version: i64,
    snapshot: &Snapshot<'_>,
) -> Result<(), StoreError> {
    let content = &snapshot.state.content;
    conn.execute(
        "INSERT INTO records
         (id, version, kind, title, title_norm, scope, status, valid_from, valid_until, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            id,
            version,
            content.kind,
            content.title,
            model::normalize_key(&content.title),
            content.scope,
            snapshot.state.status.as_str(),
            content.valid_from.map(|value| value.to_string()),
            content.valid_until.map(|value| value.to_string()),
            snapshot.created_at.to_string(),
            snapshot.created_at.to_string(),
        ],
    )?;

    Ok(())
}

pub(super) fn replace_derived(
    conn: &Connection,
    id: &str,
    state: &RecordState,
) -> Result<(), StoreError> {
    conn.execute("DELETE FROM record_aliases WHERE record_id = ?1", [id])?;
    for alias in &state.content.aliases {
        conn.execute(
            "INSERT INTO record_aliases (record_id, alias_norm) VALUES (?1, ?2)",
            params![id, model::normalize_key(alias)],
        )?;
    }

    conn.execute("DELETE FROM links WHERE from_id = ?1", [id])?;
    for link in &state.links {
        conn.execute(
            "INSERT INTO links (from_id, link_type, to_id) VALUES (?1, ?2, ?3)",
            params![id, link.link_type, link.target],
        )?;
    }

    Ok(())
}

fn normalize_state(state: RecordState) -> Result<RecordState, StoreError> {
    let RecordState {
        content,
        status,
        sources,
        links,
    } = state;
    let content = content.normalize().map_err(StoreError::Invalid)?;
    // An untrimmed type stores a relation that never equals the one `ck link`
    // writes, so every write path stores the type the store checks.
    let links = links
        .into_iter()
        .map(|mut link| {
            link.link_type = model::validate_link_type(&link.link_type).map_err(link_type_error)?;

            Ok(link)
        })
        .collect::<Result<Vec<_>, StoreError>>()?;

    Ok(RecordState {
        content,
        status,
        sources,
        links,
    })
}

fn validate_links(
    conn: &Connection,
    state: &RecordState,
    own_id: Option<&str>,
) -> Result<(), StoreError> {
    for link in &state.links {
        model::validate_link_type(&link.link_type).map_err(link_type_error)?;
        if own_id == Some(link.target.as_str()) {
            return Err(StoreError::Invalid(
                "cannot link a record to itself".to_string(),
            ));
        }
        if !ids::is_valid_id(&link.target) {
            return Err(StoreError::NotFound(format!("no record {}", link.target)));
        }
        let exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM records WHERE id = ?1)",
            [&link.target],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(StoreError::NotFound(format!("no record {}", link.target)));
        }
    }

    Ok(())
}

pub(crate) fn create_record_tx(
    conn: &Connection,
    state: RecordState,
    change: &Change,
    now: Timestamp,
) -> Result<String, StoreError> {
    let state = normalize_state(state)?;
    validate_links(conn, &state, None)?;

    for _ in 0..5 {
        let id = ids::new_id();
        let exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM records WHERE id = ?1)",
            [&id],
            |row| row.get(0),
        )?;
        if exists {
            continue;
        }

        let snapshot = Snapshot {
            state: &state,
            change,
            created_at: now,
        };
        insert_head(conn, &id, 1, &snapshot)?;
        insert_version(conn, &id, 1, &snapshot)?;
        replace_derived(conn, &id, &state)?;
        let seq: i64 = conn.query_row("SELECT seq FROM records WHERE id = ?1", [&id], |row| {
            row.get(0)
        })?;
        insert_fts(conn, seq, &state.content)?;

        return Ok(id);
    }

    Err(StoreError::Data(
        "could not allocate a unique record id".to_string(),
    ))
}

pub(crate) fn write_version_tx(
    conn: &Connection,
    id: &str,
    base_version: i64,
    state: RecordState,
    change: &Change,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let state = normalize_state(state)?;

    let Some(head) = head_row(conn, id)? else {
        return Err(StoreError::NotFound(format!("no record {id}")));
    };
    if head.version != base_version {
        return Err(StoreError::VersionConflict {
            id: id.to_string(),
            current_version: head.version,
        });
    }

    let Some(head_record) = load_record(conn, id, None)? else {
        return Err(StoreError::Data(format!("record {id} has no head version")));
    };
    if head_record.state == state && change.action != Action::Restore {
        return Ok(false);
    }

    validate_links(conn, &state, Some(id))?;

    let next_version = head.version + 1;
    let snapshot = Snapshot {
        state: &state,
        change,
        created_at: now,
    };
    insert_version(conn, id, next_version, &snapshot)?;
    conn.execute(
        "UPDATE records SET version = ?2, kind = ?3, title = ?4, title_norm = ?5, scope = ?6,
         status = ?7, valid_from = ?8, valid_until = ?9, updated_at = ?10 WHERE id = ?1",
        params![
            id,
            next_version,
            state.content.kind,
            state.content.title,
            model::normalize_key(&state.content.title),
            state.content.scope,
            state.status.as_str(),
            state.content.valid_from.map(|value| value.to_string()),
            state.content.valid_until.map(|value| value.to_string()),
            now.to_string(),
        ],
    )?;
    replace_derived(conn, id, &state)?;
    conn.execute("DELETE FROM records_fts WHERE rowid = ?1", [head.seq])?;
    insert_fts(conn, head.seq, &state.content)?;

    Ok(true)
}

impl Store {
    pub fn create_record(
        &mut self,
        state: RecordState,
        change: &Change,
    ) -> Result<StoredRecord, StoreError> {
        let now = model::now();
        let transaction = self.conn.unchecked_transaction()?;
        let id = create_record_tx(&transaction, state, change, now)?;
        transaction.commit()?;

        load_record(&self.conn, &id, None)?
            .ok_or_else(|| StoreError::Data("record vanished after it was created".to_string()))
    }

    pub fn get_record(&self, id: &str) -> Result<Option<StoredRecord>, StoreError> {
        load_record(&self.conn, id, None)
    }

    pub fn get_version(&self, id: &str, version: i64) -> Result<Option<StoredRecord>, StoreError> {
        load_record(&self.conn, id, Some(version))
    }

    pub fn write_version(
        &mut self,
        id: &str,
        base_version: i64,
        state: RecordState,
        change: &Change,
    ) -> Result<WriteResult, StoreError> {
        let now = model::now();
        let transaction = self.conn.unchecked_transaction()?;
        let changed = write_version_tx(&transaction, id, base_version, state, change, now)?;
        transaction.commit()?;

        let record = load_record(&self.conn, id, None)?
            .ok_or_else(|| StoreError::Data(format!("record {id} vanished after a write")))?;

        Ok(WriteResult { changed, record })
    }

    pub fn view_of(&self, record: &StoredRecord) -> Result<RecordView, StoreError> {
        let mut links = Vec::new();
        for link in &record.state.links {
            let target: Option<(String, String)> = self
                .conn
                .query_row(
                    "SELECT title, status FROM records WHERE id = ?1",
                    [&link.target],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((title, status)) = target {
                let status = Status::parse(&status)
                    .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;
                links.push(LinkView {
                    link_type: link.link_type.clone(),
                    target: link.target.clone(),
                    title,
                    status,
                });
            }
        }

        let conflict_with = if record.state.status == Status::Conflict {
            self.conflict_sides(record)?
        } else {
            Vec::new()
        };

        Ok(RecordView {
            id: record.id.clone(),
            version: record.version,
            current_version: record.current_version,
            kind: record.state.content.kind.clone(),
            title: record.state.content.title.clone(),
            body: record.state.content.body.clone(),
            aliases: record.state.content.aliases.clone(),
            scope: record.state.content.scope.clone(),
            status: record.state.status,
            valid_from: record.state.content.valid_from,
            valid_until: record.state.content.valid_until,
            sources: record.state.sources.clone(),
            links,
            conflict_with,
            created_at: record.created_at,
            updated_at: record.updated_at,
            updated_by: UpdatedBy {
                device: record.change.device.clone(),
                action: record.change.action.as_str().to_string(),
                restored_from: record.change.restored_from,
            },
        })
    }

    fn conflict_sides(&self, record: &StoredRecord) -> Result<Vec<ConflictSide>, StoreError> {
        let mut ids: Vec<String> = record
            .state
            .links
            .iter()
            .filter(|link| link.link_type == CONFLICTS_WITH)
            .map(|link| link.target.clone())
            .collect();

        let mut statement = self.conn.prepare(
            "SELECT from_id FROM links WHERE to_id = ?1 AND link_type = ?2 ORDER BY from_id",
        )?;
        let rows = statement.query_map(params![record.id, CONFLICTS_WITH], |row| {
            row.get::<_, String>(0)
        })?;
        for row in rows {
            ids.push(row?);
        }

        let mut seen = HashSet::new();
        let mut sides = Vec::new();
        for other_id in ids {
            if other_id == record.id || !seen.insert(other_id.clone()) {
                continue;
            }
            let Some(other) = load_record(&self.conn, &other_id, None)? else {
                continue;
            };
            sides.push(ConflictSide {
                id: other.id,
                version: other.version,
                title: other.state.content.title,
                body: other.state.content.body,
                status: other.state.status,
                scope: other.state.content.scope,
                valid_from: other.state.content.valid_from,
                valid_until: other.state.content.valid_until,
                sources: other.state.sources,
            });
        }

        Ok(sides)
    }

    pub fn record_view(
        &self,
        id: &str,
        version: Option<i64>,
    ) -> Result<Option<RecordView>, StoreError> {
        let record = load_record(&self.conn, id, version)?;

        record.map(|record| self.view_of(&record)).transpose()
    }

    pub fn related(&self, id: &str) -> Result<Option<Vec<RelatedItem>>, StoreError> {
        if head_row(&self.conn, id)?.is_none() {
            return Ok(None);
        }

        let mut items = self.related_direction(
            "SELECT l.link_type, r.id, r.title, r.status, r.scope, r.valid_from, r.valid_until
             FROM links l JOIN records r ON r.id = l.to_id
             WHERE l.from_id = ?1 ORDER BY l.link_type, r.id",
            id,
            Direction::Out,
        )?;
        items.extend(self.related_direction(
            "SELECT l.link_type, r.id, r.title, r.status, r.scope, r.valid_from, r.valid_until
             FROM links l JOIN records r ON r.id = l.from_id
             WHERE l.to_id = ?1 ORDER BY l.link_type, r.id",
            id,
            Direction::In,
        )?);

        Ok(Some(items))
    }

    fn related_direction(
        &self,
        sql: &str,
        id: &str,
        direction: Direction,
    ) -> Result<Vec<RelatedItem>, StoreError> {
        let mut statement = self.conn.prepare(sql)?;
        let rows = statement.query_map([id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })?;

        let mut items = Vec::new();
        for row in rows {
            let (link_type, other_id, title, status, scope, valid_from, valid_until) = row?;
            let status = Status::parse(&status)
                .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;
            items.push(RelatedItem {
                direction,
                link_type,
                id: other_id,
                title,
                status,
                scope,
                valid_from: parse_optional_time(valid_from, "valid_from")?,
                valid_until: parse_optional_time(valid_until, "valid_until")?,
            });
        }

        Ok(items)
    }

    pub fn counts(&self) -> Result<RecordCounts, StoreError> {
        let mut counts = RecordCounts {
            total: 0,
            unverified: 0,
            confirmed: 0,
            outdated: 0,
            conflict: 0,
            archived: 0,
        };

        let mut statement = self
            .conn
            .prepare("SELECT status, COUNT(*) FROM records GROUP BY status")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (status, count) = row?;
            match status.as_str() {
                "unverified" => counts.unverified = count,
                "confirmed" => counts.confirmed = count,
                "outdated" => counts.outdated = count,
                "conflict" => counts.conflict = count,
                "archived" => counts.archived = count,
                _ => {}
            }
            counts.total += count;
        }

        Ok(counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Author, Quote};
    use std::sync::{Arc, Barrier};
    use std::time::{Duration, Instant};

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

    fn state(title: &str, body: &str) -> RecordState {
        RecordState::new_from_client(content(title, body), "dev", model::now())
    }

    fn add_change() -> Change {
        Change {
            action: Action::Add,
            device: Some("dev".to_string()),
            restored_from: None,
        }
    }

    fn edit_change() -> Change {
        Change {
            action: Action::Edit,
            device: Some("dev".to_string()),
            restored_from: None,
        }
    }

    fn restore_change(version: i64) -> Change {
        Change {
            action: Action::Restore,
            device: Some("dev".to_string()),
            restored_from: Some(version),
        }
    }

    fn create(store: &mut Store, title: &str, body: &str) -> StoredRecord {
        store
            .create_record(state(title, body), &add_change())
            .unwrap()
    }

    fn with_body(record: &StoredRecord, body: &str) -> RecordState {
        let mut state = record.state.clone();
        state.content.body = body.to_string();

        state
    }

    fn version_count(store: &Store, id: &str) -> i64 {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM record_versions WHERE record_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn fts_count(store: &Store, word: &str) -> i64 {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM records_fts WHERE records_fts MATCH ?1",
                [word],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn user_version(store: &Store) -> i64 {
        store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn writes_in_one_transaction_roll_back_together() {
        let mut store = Store::open_in_memory().unwrap();
        let existing = create(&mut store, "Existing", "one");
        let total = store.counts().unwrap().total;

        {
            let transaction = store.conn.unchecked_transaction().unwrap();
            create_record_tx(
                &transaction,
                state("Rolled back", "body"),
                &add_change(),
                model::now(),
            )
            .unwrap();
            write_version_tx(
                &transaction,
                &existing.id,
                1,
                with_body(&existing, "two"),
                &edit_change(),
                model::now(),
            )
            .unwrap();
        }

        assert_eq!(store.counts().unwrap().total, total);
        assert_eq!(store.get_record(&existing.id).unwrap().unwrap().version, 1);
    }

    #[test]
    fn extract_action_round_trips_through_the_store() {
        let mut store = Store::open_in_memory().unwrap();
        let created = create(&mut store, "Title", "one");
        let change = Change {
            action: Action::Extract,
            device: None,
            restored_from: None,
        };

        store
            .write_version(&created.id, 1, with_body(&created, "two"), &change)
            .unwrap();

        let view = store.record_view(&created.id, None).unwrap().unwrap();
        assert_eq!(view.updated_by.action, "extract");
        assert_eq!(view.updated_by.device, None);
    }

    #[test]
    fn create_then_get_round_trips() {
        let mut store = Store::open_in_memory().unwrap();
        let created = create(&mut store, "Title", "body");

        assert_eq!(created.version, 1);
        assert_eq!(created.current_version, 1);
        assert_eq!(created.change.action, Action::Add);

        let fetched = store.get_record(&created.id).unwrap().unwrap();
        assert_eq!(fetched.state, created.state);

        let view = store.record_view(&created.id, None).unwrap().unwrap();
        assert_eq!(view.updated_by.action, "add");
        assert_eq!(view.updated_by.device.as_deref(), Some("dev"));
    }

    #[test]
    fn write_version_creates_next_version_with_same_id() {
        let mut store = Store::open_in_memory().unwrap();
        let created = create(&mut store, "Title", "one");

        let result = store
            .write_version(&created.id, 1, with_body(&created, "two"), &edit_change())
            .unwrap();

        assert_eq!(result.record.id, created.id);
        assert_eq!(result.record.version, 2);
        assert_eq!(
            store
                .get_version(&created.id, 1)
                .unwrap()
                .unwrap()
                .state
                .content
                .body,
            "one"
        );
        assert_eq!(
            store
                .get_record(&created.id)
                .unwrap()
                .unwrap()
                .state
                .content
                .body,
            "two"
        );
    }

    #[test]
    fn stale_base_version_is_conflict_and_writes_nothing() {
        let mut store = Store::open_in_memory().unwrap();
        let created = create(&mut store, "Title", "one");

        store
            .write_version(&created.id, 1, with_body(&created, "two"), &edit_change())
            .unwrap();

        let error = store
            .write_version(&created.id, 1, with_body(&created, "three"), &edit_change())
            .unwrap_err();

        match error {
            StoreError::VersionConflict {
                current_version, ..
            } => assert_eq!(current_version, 2),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(version_count(&store, &created.id), 2);
        assert_eq!(
            store
                .get_record(&created.id)
                .unwrap()
                .unwrap()
                .state
                .content
                .body,
            "two"
        );
    }

    #[test]
    fn identical_state_creates_no_version() {
        let mut store = Store::open_in_memory().unwrap();
        let created = create(&mut store, "Title", "one");

        let result = store
            .write_version(&created.id, 1, created.state.clone(), &edit_change())
            .unwrap();

        assert!(!result.changed);
        assert_eq!(result.record.version, 1);
        assert_eq!(version_count(&store, &created.id), 1);
    }

    #[test]
    fn restore_of_state_equal_to_head_still_creates_version() {
        let mut store = Store::open_in_memory().unwrap();
        let created = create(&mut store, "Title", "one");
        let original = created.state.clone();
        store
            .write_version(&created.id, 1, with_body(&created, "two"), &edit_change())
            .unwrap();

        let third = store
            .write_version(&created.id, 2, original.clone(), &restore_change(1))
            .unwrap();
        assert!(third.changed);
        assert_eq!(third.record.version, 3);
        assert_eq!(third.record.change.restored_from, Some(1));

        let fourth = store
            .write_version(&created.id, 3, original, &restore_change(1))
            .unwrap();
        assert!(fourth.changed);
        assert_eq!(fourth.record.version, 4);
        assert_eq!(fourth.record.change.restored_from, Some(1));
    }

    #[test]
    fn restore_copies_old_snapshot_as_new_version() {
        let mut store = Store::open_in_memory().unwrap();
        let created = create(&mut store, "Title", "one");
        let first = store.get_version(&created.id, 1).unwrap().unwrap();
        store
            .write_version(&created.id, 1, with_body(&created, "two"), &edit_change())
            .unwrap();

        let restored = store
            .write_version(&created.id, 2, first.state.clone(), &restore_change(1))
            .unwrap();

        assert_eq!(restored.record.version, 3);
        assert_eq!(restored.record.state.content.body, "one");
        assert_eq!(restored.record.state.sources, first.state.sources);
        assert_eq!(restored.record.change.restored_from, Some(1));
    }

    #[test]
    fn write_replaces_head_aliases_links_and_fts() {
        let mut store = Store::open_in_memory().unwrap();
        let mut first = content("Title", "oldword");
        first.aliases = vec!["oldalias".to_string()];
        let record = store
            .create_record(
                RecordState::new_from_client(first, "dev", model::now()),
                &add_change(),
            )
            .unwrap();
        let target = create(&mut store, "Target", "target");

        assert_eq!(fts_count(&store, "oldword"), 1);

        let mut updated = content("Title", "newbody");
        updated.aliases = vec!["newalias".to_string()];
        let mut new_state = RecordState {
            content: updated,
            ..record.state.clone()
        };
        new_state.links.push(Link {
            link_type: "consumes".to_string(),
            target: target.id.clone(),
        });
        store
            .write_version(&record.id, 1, new_state, &edit_change())
            .unwrap();

        let old_alias: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM record_aliases WHERE record_id = ?1 AND alias_norm = 'oldalias'",
                [&record.id],
                |row| row.get(0),
            )
            .unwrap();
        let new_alias: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM record_aliases WHERE record_id = ?1 AND alias_norm = 'newalias'",
                [&record.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_alias, 0);
        assert_eq!(new_alias, 1);
        assert_eq!(fts_count(&store, "oldword"), 0);
        assert_eq!(fts_count(&store, "newbody"), 1);

        let other = create(&mut store, "Other target", "other");
        let head = store.get_record(&record.id).unwrap().unwrap();
        let mut relinked = head.state.clone();
        relinked.links = vec![Link {
            link_type: "uses".to_string(),
            target: other.id.clone(),
        }];
        store
            .write_version(&record.id, 2, relinked, &edit_change())
            .unwrap();

        let links: Vec<(String, String)> = store
            .conn
            .prepare("SELECT link_type, to_id FROM links WHERE from_id = ?1")
            .unwrap()
            .query_map([&record.id], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(links, vec![("uses".to_string(), other.id.clone())]);
        assert!(store.related(&target.id).unwrap().unwrap().is_empty());
        let incoming = store.related(&other.id).unwrap().unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].id, record.id);
        assert_eq!(incoming[0].direction, Direction::In);
    }

    #[test]
    fn link_to_missing_record_is_not_found_and_writes_nothing() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Title", "one");
        let mut broken = with_body(&record, "two");
        broken.links.push(Link {
            link_type: "consumes".to_string(),
            target: "0000000000".to_string(),
        });

        let error = store
            .write_version(&record.id, 1, broken, &edit_change())
            .unwrap_err();

        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        assert_eq!(version_count(&store, &record.id), 1);
    }

    #[test]
    fn related_lists_both_directions() {
        let mut store = Store::open_in_memory().unwrap();
        let a = create(&mut store, "A", "a");
        let b = create(&mut store, "B", "b");
        let mut linked = a.state.clone();
        linked.links.push(Link {
            link_type: "consumes".to_string(),
            target: b.id.clone(),
        });
        store
            .write_version(&a.id, 1, linked, &edit_change())
            .unwrap();

        let outgoing = store.related(&a.id).unwrap().unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].direction, Direction::Out);
        assert_eq!(outgoing[0].link_type, "consumes");
        assert_eq!(outgoing[0].id, b.id);

        let incoming = store.related(&b.id).unwrap().unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].direction, Direction::In);
        assert_eq!(incoming[0].id, a.id);

        assert!(store.related("0123456789").unwrap().is_none());
    }

    #[test]
    fn conflict_view_shows_both_sides() {
        let mut store = Store::open_in_memory().unwrap();
        let c1 = create(&mut store, "C1", "one");
        let c2 = create(&mut store, "C2", "two");
        let now = model::now();

        let mut c2_content = c2.state.content.clone();
        c2_content.valid_from = Some("2026-11-01T00:00:00Z".parse().unwrap());
        c2_content.valid_until = Some("2026-11-30T00:00:00Z".parse().unwrap());
        let c2_state = RecordState {
            content: c2_content,
            status: Status::Conflict,
            sources: vec![Source::Session {
                harness: "claude".to_string(),
                session: "s1".to_string(),
                quotes: vec![Quote {
                    author: Author::User,
                    at: None,
                    text: "claim".to_string(),
                }],
                added_at: now,
            }],
            links: Vec::new(),
        };
        store
            .write_version(&c2.id, 1, c2_state, &edit_change())
            .unwrap();

        let mut c1_state = c1.state.clone();
        c1_state.status = Status::Conflict;
        c1_state.links.push(Link {
            link_type: CONFLICTS_WITH.to_string(),
            target: c2.id.clone(),
        });
        store
            .write_version(&c1.id, 1, c1_state, &edit_change())
            .unwrap();

        let view = store.record_view(&c1.id, None).unwrap().unwrap();
        assert_eq!(view.conflict_with.len(), 1);
        assert_eq!(view.conflict_with[0].id, c2.id);
        assert_eq!(view.conflict_with[0].body, "two");
        assert!(!view.conflict_with[0].sources.is_empty());
        assert_eq!(
            view.conflict_with[0].valid_from,
            Some("2026-11-01T00:00:00Z".parse().unwrap())
        );

        let reverse = store.record_view(&c2.id, None).unwrap().unwrap();
        assert_eq!(reverse.conflict_with.len(), 1);
        assert_eq!(reverse.conflict_with[0].id, c1.id);
    }

    #[test]
    fn counts_by_status() {
        let mut store = Store::open_in_memory().unwrap();

        assert_eq!(
            store.counts().unwrap(),
            RecordCounts {
                total: 0,
                unverified: 0,
                confirmed: 0,
                outdated: 0,
                conflict: 0,
                archived: 0,
            }
        );

        create(&mut store, "Title", "body");
        let counts = store.counts().unwrap();
        assert_eq!(counts.total, 1);
        assert_eq!(counts.unverified, 1);
        assert_eq!(counts.confirmed, 0);
    }

    #[test]
    fn open_file_applies_migrations_once() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");

        let mut store = Store::open(&path).unwrap();
        assert_eq!(
            user_version(&store),
            crate::store::schema::MIGRATIONS.len() as i64
        );
        let created = create(&mut store, "Title", "body");
        drop(store);

        let store = Store::open(&path).unwrap();
        assert_eq!(
            user_version(&store),
            crate::store::schema::MIGRATIONS.len() as i64
        );
        assert!(store.get_record(&created.id).unwrap().is_some());
    }

    #[test]
    fn newer_schema_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }

        let error = Store::open(&path).unwrap_err();

        assert!(matches!(error, StoreError::Invalid(_)), "{error:?}");
        assert!(error.to_string().contains("newer"));
    }

    #[test]
    fn concurrent_open_migrates_once() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();

        for _ in 0..2 {
            let path = path.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();

                Store::open(&path)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }));
        }

        for handle in handles {
            handle.join().unwrap().unwrap();
        }

        let store = Store::open(&path).unwrap();
        assert_eq!(
            user_version(&store),
            crate::store::schema::MIGRATIONS.len() as i64
        );
    }

    #[test]
    fn locked_database_write_is_busy_and_writes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();

        let started = Instant::now();
        let error = store
            .create_record(state("Title", "body"), &add_change())
            .unwrap_err();

        assert!(matches!(error, StoreError::Busy(_)), "{error:?}");
        assert!(started.elapsed() >= Duration::from_secs(1));

        other.execute_batch("ROLLBACK").unwrap();
        assert_eq!(store.counts().unwrap().total, 0);
    }

    #[test]
    fn garbage_file_fails_to_open() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        std::fs::write(&path, b"this is not a database").unwrap();

        let error = Store::open(&path).unwrap_err();

        assert!(
            error.to_string().contains("file is not a database"),
            "{error}"
        );
    }
}
