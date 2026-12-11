use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::correct::state_fingerprint;
use crate::ids;
use crate::model::{Action, Change, RecordContent, Status};
use crate::store::records::{load_record, parse_optional_time, parse_time, write_version_tx};
use crate::store::{Store, StoreError};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowseFilter {
    pub scope: Option<String>,
    pub kind: Option<String>,
    pub status: Option<Status>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowseRow {
    pub id: String,
    pub version: i64,
    pub kind: String,
    pub title: String,
    pub scope: String,
    pub status: Status,
    pub valid_from: Option<Timestamp>,
    pub valid_until: Option<Timestamp>,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DocsStatuses {
    Default,
    WithOutdated,
    WithArchived,
}

impl DocsStatuses {
    pub fn parse(with: Option<&str>) -> Option<DocsStatuses> {
        match with {
            None => Some(DocsStatuses::Default),
            Some("outdated") => Some(DocsStatuses::WithOutdated),
            Some("archived") => Some(DocsStatuses::WithArchived),
            Some(_) => None,
        }
    }

    pub fn statuses(self) -> &'static [Status] {
        match self {
            DocsStatuses::Default => &[Status::Confirmed, Status::Unverified, Status::Conflict],
            DocsStatuses::WithOutdated => &[
                Status::Confirmed,
                Status::Unverified,
                Status::Conflict,
                Status::Outdated,
            ],
            DocsStatuses::WithArchived => &[
                Status::Confirmed,
                Status::Unverified,
                Status::Conflict,
                Status::Outdated,
                Status::Archived,
            ],
        }
    }

    pub fn query_value(self) -> Option<&'static str> {
        match self {
            DocsStatuses::Default => None,
            DocsStatuses::WithOutdated => Some("outdated"),
            DocsStatuses::WithArchived => Some("archived"),
        }
    }

    // The names are compiled-in literals, never request text.
    fn sql_list(self) -> String {
        self.statuses()
            .iter()
            .map(|status| format!("'{}'", status.as_str()))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocRecord {
    pub id: String,
    pub version: i64,
    pub kind: String,
    pub title: String,
    pub status: Status,
    pub updated_at: Timestamp,
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facets {
    pub scopes: Vec<(String, i64)>,
    pub kinds: Vec<(String, i64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionSummary {
    pub version: i64,
    pub title: String,
    pub status: Status,
    pub action: Action,
    pub device: Option<String>,
    pub restored_from: Option<i64>,
    pub created_at: Timestamp,
}

pub fn owner_digest(conn: &Connection) -> Result<Option<String>, StoreError> {
    Ok(crate::store::owner::owner_password_hash(conn)?.map(|hash| ids::token_hash(&hash)))
}

pub fn web_session_valid(
    conn: &Connection,
    token_hash: &str,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let Some(current) = owner_digest(conn)? else {
        return Ok(false);
    };
    let digest: Option<String> = conn
        .query_row(
            "SELECT owner_digest FROM web_sessions WHERE token_hash = ?1 AND expires_at > ?2",
            params![token_hash, now.to_string()],
            |row| row.get(0),
        )
        .optional()?;

    Ok(digest.as_deref() == Some(current.as_str()))
}

pub fn docs_scopes(
    conn: &Connection,
    statuses: DocsStatuses,
) -> Result<Vec<(String, i64)>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT scope, COUNT(*) FROM records WHERE status IN ({}) GROUP BY scope ORDER BY scope",
        statuses.sql_list()
    ))?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;

    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn docs_records(
    conn: &Connection,
    scope: &str,
    statuses: DocsStatuses,
) -> Result<Vec<DocRecord>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT r.id, r.version, r.kind, r.title, r.status, r.updated_at, v.body
         FROM records r
         JOIN record_versions v ON v.record_id = r.id AND v.version = r.version
         WHERE r.scope = ?1 AND r.status IN ({})
         ORDER BY r.id",
        statuses.sql_list()
    ))?;
    let rows = statement.query_map([scope], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
        ))
    })?;

    let mut records = Vec::new();
    for row in rows {
        let (id, version, kind, title, status, updated_at, body) = row?;
        let status = Status::parse(&status)
            .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;
        records.push(DocRecord {
            id,
            version,
            kind,
            title,
            status,
            updated_at: parse_time(&updated_at, "updated_at")?,
            body,
        });
    }

    Ok(records)
}

pub fn scope_has_records(conn: &Connection, scope: &str) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM records WHERE scope = ?1)",
        [scope],
        |row| row.get(0),
    )?)
}

impl Store {
    pub fn owner_digest(&self) -> Result<Option<String>, StoreError> {
        owner_digest(&self.conn)
    }

    pub fn create_web_session(
        &mut self,
        token_hash: &str,
        owner_digest: &str,
        now: Timestamp,
        expires_at: Timestamp,
    ) -> Result<(), StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let current = transaction
            .query_row("SELECT password_hash FROM owner WHERE id = 1", [], |row| {
                row.get::<_, String>(0)
            })
            .optional()?
            .map(|hash| ids::token_hash(&hash));
        if current.as_deref() != Some(owner_digest) {
            return Err(StoreError::Invalid(
                "the owner password changed; log in again".to_string(),
            ));
        }
        transaction.execute(
            "DELETE FROM web_sessions WHERE expires_at <= ?1",
            [now.to_string()],
        )?;
        transaction.execute(
            "INSERT INTO web_sessions (token_hash, owner_digest, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                token_hash,
                owner_digest,
                now.to_string(),
                expires_at.to_string()
            ],
        )?;
        transaction.commit()?;

        Ok(())
    }

    pub fn web_session_valid(&self, token_hash: &str, now: Timestamp) -> Result<bool, StoreError> {
        web_session_valid(&self.conn, token_hash, now)
    }

    pub fn delete_web_session(&mut self, token_hash: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM web_sessions WHERE token_hash = ?1",
            [token_hash],
        )?;

        Ok(())
    }

    pub fn browse_records(
        &self,
        filter: &BrowseFilter,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<BrowseRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, version, kind, title, scope, status, valid_from, valid_until, updated_at
             FROM records
             WHERE (?1 IS NULL OR scope = ?1)
               AND (?2 IS NULL OR kind = ?2)
               AND (?3 IS NULL OR status = ?3)
               AND (?3 IS NOT NULL OR status <> 'archived')
             ORDER BY updated_at DESC, id
             LIMIT ?4 OFFSET ?5",
        )?;
        let status = filter.status.map(|status| status.as_str());
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let offset = i64::try_from(offset).unwrap_or(i64::MAX);
        let rows = statement.query_map(
            params![
                filter.scope.as_deref(),
                filter.kind.as_deref(),
                status,
                limit,
                offset
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                ))
            },
        )?;

        let mut browse_rows = Vec::new();
        for row in rows {
            let (id, version, kind, title, scope, status, valid_from, valid_until, updated_at) =
                row?;
            let status = Status::parse(&status)
                .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;
            browse_rows.push(BrowseRow {
                id,
                version,
                kind,
                title,
                scope,
                status,
                valid_from: parse_optional_time(valid_from, "valid_from")?,
                valid_until: parse_optional_time(valid_until, "valid_until")?,
                updated_at: parse_time(&updated_at, "updated_at")?,
            });
        }

        Ok(browse_rows)
    }

    pub fn browse_facets(&self) -> Result<Facets, StoreError> {
        Ok(Facets {
            scopes: self.browse_facet("scope")?,
            kinds: self.browse_facet("kind")?,
        })
    }

    fn browse_facet(&self, column: &str) -> Result<Vec<(String, i64)>, StoreError> {
        // The column name is one of two compiled-in literals, never request text.
        let mut statement = self.conn.prepare(&format!(
            "SELECT {column}, COUNT(*) FROM records GROUP BY {column} ORDER BY {column}"
        ))?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;

        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn docs_scopes(&self, statuses: DocsStatuses) -> Result<Vec<(String, i64)>, StoreError> {
        docs_scopes(&self.conn, statuses)
    }

    pub fn docs_records(
        &self,
        scope: &str,
        statuses: DocsStatuses,
    ) -> Result<Vec<DocRecord>, StoreError> {
        docs_records(&self.conn, scope, statuses)
    }

    pub fn scope_has_records(&self, scope: &str) -> Result<bool, StoreError> {
        scope_has_records(&self.conn, scope)
    }

    pub fn version_list(&self, id: &str) -> Result<Option<Vec<VersionSummary>>, StoreError> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM records WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(None);
        }

        let mut statement = self.conn.prepare(
            "SELECT version, title, status, action, device, restored_from, created_at
             FROM record_versions WHERE record_id = ?1 ORDER BY version DESC",
        )?;
        let rows = statement.query_map([id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, String>(6)?,
            ))
        })?;

        let mut versions = Vec::new();
        for row in rows {
            let (version, title, status, action, device, restored_from, created_at) = row?;
            let status = Status::parse(&status)
                .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;
            let action = Action::parse(&action)
                .ok_or_else(|| StoreError::Data(format!("unknown record action {action:?}")))?;
            versions.push(VersionSummary {
                version,
                title,
                status,
                action,
                device,
                restored_from,
                created_at: parse_time(&created_at, "created_at")?,
            });
        }

        Ok(Some(versions))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerChange {
    Edit(RecordContent),
    Confirm(Option<String>),
    Restore {
        version: i64,
        version_fingerprint: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerOutcome {
    Unchanged,
    Written { version: i64 },
}

impl Store {
    pub fn owner_change(
        &mut self,
        id: &str,
        base_version: i64,
        base_fingerprint: &str,
        change: OwnerChange,
        device: &str,
        now: Timestamp,
    ) -> Result<OwnerOutcome, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let head = load_record(&transaction, id, None)?
            .ok_or_else(|| StoreError::NotFound(format!("no record {id}")))?;
        if head.version != base_version || state_fingerprint(&head.state) != base_fingerprint {
            return Err(StoreError::VersionConflict {
                id: id.to_string(),
                current_version: head.version,
            });
        }

        let (state, action, restored_from) = match change {
            OwnerChange::Edit(content) => {
                if content == head.state.content {
                    return Ok(OwnerOutcome::Unchanged);
                }
                (head.state.owner_edit(content, now), Action::Edit, None)
            }
            OwnerChange::Confirm(note) => {
                (head.state.owner_confirm(note, now), Action::Confirm, None)
            }
            OwnerChange::Restore {
                version,
                version_fingerprint,
            } => {
                let old = load_record(&transaction, id, Some(version))?.ok_or_else(|| {
                    StoreError::NotFound(format!("record {id} has no version {version}"))
                })?;
                if version == head.version {
                    return Err(StoreError::Invalid(format!(
                        "version {version} is the current version of {id}"
                    )));
                }
                if state_fingerprint(&old.state) != version_fingerprint {
                    return Err(StoreError::VersionConflict {
                        id: id.to_string(),
                        current_version: head.version,
                    });
                }
                (
                    old.state.owner_confirm(None, now),
                    Action::Restore,
                    Some(version),
                )
            }
        };
        write_version_tx(
            &transaction,
            id,
            base_version,
            state,
            &Change {
                action,
                device: Some(device.to_string()),
                restored_from,
            },
            now,
        )?;
        transaction.commit()?;

        Ok(OwnerOutcome::Written {
            version: base_version + 1,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{self, Change, RecordContent, RecordState, Source};
    use crate::store::StoredRecord;
    use jiff::SignedDuration;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn content(title: &str, scope: &str, kind: &str) -> RecordContent {
        RecordContent {
            kind: kind.to_string(),
            title: title.to_string(),
            body: format!("body of {title}"),
            aliases: Vec::new(),
            scope: scope.to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn seed(store: &mut Store, title: &str, scope: &str, kind: &str) -> StoredRecord {
        let state = RecordState::new_from_client(content(title, scope, kind), "dev", model::now());
        store
            .create_record(
                state,
                &Change {
                    action: Action::Add,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap()
    }

    fn set_status(store: &Store, id: &str, status: Status) {
        store
            .conn
            .execute(
                "UPDATE records SET status = ?2 WHERE id = ?1",
                params![id, status.as_str()],
            )
            .unwrap();
    }

    fn set_updated(store: &Store, id: &str, text: &str) {
        store
            .conn
            .execute(
                "UPDATE records SET updated_at = ?2 WHERE id = ?1",
                params![id, text],
            )
            .unwrap();
    }

    fn edit_body(store: &mut Store, record: &StoredRecord, body: &str) {
        let mut state = record.state.clone();
        state.content.body = body.to_string();
        store
            .write_version(
                &record.id,
                record.version,
                state,
                &Change {
                    action: Action::Edit,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
    }

    fn seed_every_status(store: &mut Store, title: &str, scope: &str) {
        for status in Status::ALL {
            let record = seed(
                store,
                &format!("{title} {}", status.as_str()),
                scope,
                "fact",
            );
            set_status(store, &record.id, status);
        }
    }

    #[test]
    fn docs_scopes_counts_by_status_set() {
        let mut store = Store::open_in_memory().unwrap();
        seed_every_status(&mut store, "g", "global");
        seed_every_status(&mut store, "a", "github.com/a/b");
        seed_every_status(&mut store, "c", "gitlab.com/c/d");

        let counts = |statuses| store.docs_scopes(statuses).unwrap();

        assert_eq!(
            counts(DocsStatuses::Default),
            vec![
                ("github.com/a/b".to_string(), 3),
                ("gitlab.com/c/d".to_string(), 3),
                ("global".to_string(), 3),
            ]
        );
        assert_eq!(counts(DocsStatuses::WithOutdated)[0].1, 4);
        assert_eq!(counts(DocsStatuses::WithArchived)[0].1, 5);
    }

    #[test]
    fn docs_records_returns_current_body() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "edited", "global", "fact");
        edit_body(&mut store, &record, "the second body");

        let records = store.docs_records("global", DocsStatuses::Default).unwrap();

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, record.id);
        assert_eq!(records[0].version, 2);
        assert_eq!(records[0].body, "the second body");
        assert_eq!(records[0].title, "edited");
    }

    #[test]
    fn docs_records_filters_scope_and_status() {
        let mut store = Store::open_in_memory().unwrap();
        let kept = seed(&mut store, "kept", "github.com/a/b", "fact");
        seed(&mut store, "elsewhere", "global", "fact");
        let outdated = seed(&mut store, "outdated", "github.com/a/b", "fact");
        set_status(&store, &outdated.id, Status::Outdated);
        let archived = seed(&mut store, "archived", "github.com/a/b", "fact");
        set_status(&store, &archived.id, Status::Archived);

        let ids = |statuses| {
            store
                .docs_records("github.com/a/b", statuses)
                .unwrap()
                .into_iter()
                .map(|record| record.id)
                .collect::<Vec<_>>()
        };

        assert_eq!(ids(DocsStatuses::Default), vec![kept.id.clone()]);
        assert_eq!(ids(DocsStatuses::WithOutdated).len(), 2);
        assert_eq!(ids(DocsStatuses::WithArchived).len(), 3);
    }

    #[test]
    fn scope_has_records_sees_archived() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "gone", "github.com/a/b", "fact");
        set_status(&store, &record.id, Status::Archived);

        assert!(store.scope_has_records("github.com/a/b").unwrap());
        assert!(!store.scope_has_records("github.com/none/such").unwrap());
    }

    #[test]
    fn docs_statuses_parse() {
        assert_eq!(DocsStatuses::parse(None), Some(DocsStatuses::Default));
        assert_eq!(
            DocsStatuses::parse(Some("outdated")),
            Some(DocsStatuses::WithOutdated)
        );
        assert_eq!(
            DocsStatuses::parse(Some("archived")),
            Some(DocsStatuses::WithArchived)
        );
        assert_eq!(DocsStatuses::parse(Some("bogus")), None);
    }

    fn session_store() -> (Store, String) {
        let mut store = Store::open_in_memory().unwrap();
        store.set_owner_password_hash("$argon2id$first").unwrap();
        let digest = store.owner_digest().unwrap().unwrap();

        (store, digest)
    }

    fn session_rows(store: &Store) -> i64 {
        store
            .conn
            .query_row("SELECT COUNT(*) FROM web_sessions", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn session_is_valid_until_it_expires() {
        let (mut store, digest) = session_store();
        let now = at("2026-12-01T00:00:00Z");
        let expires = now + SignedDuration::from_secs(3600);
        store
            .create_web_session("hash", &digest, now, expires)
            .unwrap();

        assert!(
            store
                .web_session_valid("hash", expires - SignedDuration::from_secs(1))
                .unwrap()
        );
        assert!(!store.web_session_valid("hash", expires).unwrap());
    }

    #[test]
    fn changing_the_owner_password_invalidates_sessions() {
        let (mut store, digest) = session_store();
        let now = at("2026-12-01T00:00:00Z");
        store
            .create_web_session("hash", &digest, now, now + SignedDuration::from_secs(3600))
            .unwrap();

        store.set_owner_password_hash("$argon2id$second").unwrap();

        assert!(!store.web_session_valid("hash", now).unwrap());
    }

    #[test]
    fn session_for_a_stale_owner_digest_is_refused() {
        let (mut store, digest) = session_store();
        let now = at("2026-12-01T00:00:00Z");
        store.set_owner_password_hash("$argon2id$second").unwrap();

        let error = store
            .create_web_session("hash", &digest, now, now + SignedDuration::from_secs(3600))
            .unwrap_err();

        assert!(matches!(error, StoreError::Invalid(_)), "{error:?}");
        assert_eq!(session_rows(&store), 0);
    }

    #[test]
    fn no_owner_password_means_no_valid_session() {
        let store = Store::open_in_memory().unwrap();
        let now = at("2026-12-01T00:00:00Z");

        assert!(!store.web_session_valid("hash", now).unwrap());
        assert_eq!(store.owner_digest().unwrap(), None);
    }

    #[test]
    fn deleted_session_is_invalid() {
        let (mut store, digest) = session_store();
        let now = at("2026-12-01T00:00:00Z");
        store
            .create_web_session("hash", &digest, now, now + SignedDuration::from_secs(3600))
            .unwrap();
        assert!(store.web_session_valid("hash", now).unwrap());

        store.delete_web_session("hash").unwrap();

        assert!(!store.web_session_valid("hash", now).unwrap());
        assert_eq!(session_rows(&store), 0);
    }

    #[test]
    fn creating_a_session_prunes_expired_ones() {
        let (mut store, digest) = session_store();
        let now = at("2026-12-01T00:00:00Z");
        store
            .create_web_session("old", &digest, now, now + SignedDuration::from_secs(60))
            .unwrap();
        let later = now + SignedDuration::from_secs(120);

        store
            .create_web_session(
                "new",
                &digest,
                later,
                later + SignedDuration::from_secs(3600),
            )
            .unwrap();

        let hashes: Vec<String> = store
            .conn
            .prepare("SELECT token_hash FROM web_sessions ORDER BY expires_at")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(hashes, vec!["new".to_string()]);
    }

    #[test]
    fn only_the_token_hash_is_stored() {
        let (mut store, digest) = session_store();
        let now = at("2026-12-01T00:00:00Z");
        let token = ids::new_token();
        let hash = ids::token_hash(&token);
        store
            .create_web_session(&hash, &digest, now, now + SignedDuration::from_secs(3600))
            .unwrap();

        let stored: String = store
            .conn
            .query_row("SELECT token_hash FROM web_sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(stored, hash);

        let columns: Vec<String> = store
            .conn
            .prepare("SELECT name FROM pragma_table_info('web_sessions')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for column in columns {
            let value: String = store
                .conn
                .query_row(
                    &format!("SELECT CAST({column} AS TEXT) FROM web_sessions"),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_ne!(value, token, "{column} holds the session token");
        }
    }

    #[test]
    fn browse_filters_by_scope_kind_and_status() {
        let mut store = Store::open_in_memory().unwrap();
        let global = seed(&mut store, "Global fact", "global", "fact");
        let repo = seed(&mut store, "Repo decision", "github.com/a/b", "decision");
        let other = seed(&mut store, "Other gotcha", "gitlab.com/c/d", "gotcha");
        set_status(&store, &other.id, Status::Archived);

        let ids_of = |filter: BrowseFilter| -> Vec<String> {
            store
                .browse_records(&filter, 50, 0)
                .unwrap()
                .iter()
                .map(|row| row.id.clone())
                .collect()
        };

        assert_eq!(
            ids_of(BrowseFilter {
                scope: Some("github.com/a/b".to_string()),
                ..BrowseFilter::default()
            }),
            vec![repo.id.clone()]
        );
        assert_eq!(
            ids_of(BrowseFilter {
                kind: Some("fact".to_string()),
                ..BrowseFilter::default()
            }),
            vec![global.id.clone()]
        );
        assert_eq!(
            ids_of(BrowseFilter {
                status: Some(Status::Archived),
                ..BrowseFilter::default()
            }),
            vec![other.id.clone()]
        );
    }

    #[test]
    fn browse_hides_archived_unless_asked() {
        let mut store = Store::open_in_memory().unwrap();
        let live = seed(&mut store, "Live", "global", "fact");
        let archived = seed(&mut store, "Archived", "global", "fact");
        set_status(&store, &archived.id, Status::Archived);

        let default = store
            .browse_records(&BrowseFilter::default(), 50, 0)
            .unwrap();
        assert_eq!(default.len(), 1);
        assert_eq!(default[0].id, live.id);

        let asked = store
            .browse_records(
                &BrowseFilter {
                    status: Some(Status::Archived),
                    ..BrowseFilter::default()
                },
                50,
                0,
            )
            .unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].id, archived.id);
    }

    #[test]
    fn browse_orders_newest_first_and_pages() {
        let mut store = Store::open_in_memory().unwrap();
        let oldest = seed(&mut store, "Oldest", "global", "fact");
        let middle = seed(&mut store, "Middle", "global", "fact");
        let newest = seed(&mut store, "Newest", "global", "fact");
        set_updated(&store, &oldest.id, "2026-12-01T00:00:00Z");
        set_updated(&store, &middle.id, "2026-12-02T00:00:00Z");
        set_updated(&store, &newest.id, "2026-12-03T00:00:00Z");

        let first = store
            .browse_records(&BrowseFilter::default(), 2, 0)
            .unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].id, newest.id);
        assert_eq!(first[0].updated_at, at("2026-12-03T00:00:00Z"));
        assert_eq!(first[1].id, middle.id);

        let second = store
            .browse_records(&BrowseFilter::default(), 2, 2)
            .unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].id, oldest.id);
    }

    #[test]
    fn facets_count_scopes_and_kinds() {
        let mut store = Store::open_in_memory().unwrap();
        seed(&mut store, "A", "global", "fact");
        seed(&mut store, "B", "global", "fact");
        seed(&mut store, "C", "github.com/a/b", "decision");

        let facets = store.browse_facets().unwrap();

        assert_eq!(
            facets.scopes,
            vec![("github.com/a/b".to_string(), 1), ("global".to_string(), 2)]
        );
        assert_eq!(
            facets.kinds,
            vec![("decision".to_string(), 1), ("fact".to_string(), 2)]
        );
    }

    #[test]
    fn owner_change_checks_version_and_fingerprints_in_one_transaction() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "global", "fact");
        let head = store.get_record(&record.id).unwrap().unwrap();
        let fingerprint = state_fingerprint(&head.state);
        let now = model::now();

        assert_eq!(
            store
                .owner_change(
                    &record.id,
                    1,
                    &fingerprint,
                    OwnerChange::Edit(head.state.content.clone()),
                    "@web",
                    now,
                )
                .unwrap(),
            OwnerOutcome::Unchanged
        );
        assert_eq!(version_rows(&store, &record.id), 1);

        let mut changed = head.state.content.clone();
        changed.body = "two".to_string();
        assert_eq!(
            store
                .owner_change(
                    &record.id,
                    1,
                    &fingerprint,
                    OwnerChange::Edit(changed),
                    "@web",
                    now,
                )
                .unwrap(),
            OwnerOutcome::Written { version: 2 }
        );
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.change.action, Action::Edit);
        assert_eq!(head.change.device.as_deref(), Some("@web"));
        assert_eq!(head.state.status, Status::Confirmed);
        assert!(
            head.state
                .sources
                .iter()
                .any(|source| matches!(source, Source::Owner { note: None, .. }))
        );

        let fingerprint = state_fingerprint(&head.state);
        assert_eq!(
            store
                .owner_change(
                    &record.id,
                    2,
                    &fingerprint,
                    OwnerChange::Confirm(Some("checked".to_string())),
                    "@web",
                    now,
                )
                .unwrap(),
            OwnerOutcome::Written { version: 3 }
        );
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.change.action, Action::Confirm);
        assert_eq!(head.state.status, Status::Confirmed);

        let first = store.get_version(&record.id, 1).unwrap().unwrap();
        let first_fingerprint = state_fingerprint(&first.state);
        let fingerprint = state_fingerprint(&head.state);
        assert_eq!(
            store
                .owner_change(
                    &record.id,
                    3,
                    &fingerprint,
                    OwnerChange::Restore {
                        version: 1,
                        version_fingerprint: first_fingerprint.clone(),
                    },
                    "@web",
                    now,
                )
                .unwrap(),
            OwnerOutcome::Written { version: 4 }
        );
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.change.action, Action::Restore);
        assert_eq!(head.change.restored_from, Some(1));
        assert_eq!(head.state.status, Status::Confirmed);
        assert_eq!(head.state.content.body, "body of Title");

        let fingerprint = state_fingerprint(&head.state);
        assert!(matches!(
            store.owner_change(
                &record.id,
                1,
                &fingerprint,
                OwnerChange::Confirm(None),
                "@web",
                now,
            ),
            Err(StoreError::VersionConflict { .. })
        ));
        assert!(matches!(
            store.owner_change(
                &record.id,
                4,
                &"0".repeat(64),
                OwnerChange::Confirm(None),
                "@web",
                now,
            ),
            Err(StoreError::VersionConflict { .. })
        ));
        assert!(matches!(
            store.owner_change(
                &record.id,
                4,
                &fingerprint,
                OwnerChange::Restore {
                    version: 1,
                    version_fingerprint: "0".repeat(64),
                },
                "@web",
                now,
            ),
            Err(StoreError::VersionConflict { .. })
        ));
        assert!(matches!(
            store.owner_change(
                &record.id,
                4,
                &fingerprint,
                OwnerChange::Restore {
                    version: 9,
                    version_fingerprint: first_fingerprint,
                },
                "@web",
                now,
            ),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            store.owner_change(
                &record.id,
                4,
                &fingerprint,
                OwnerChange::Restore {
                    version: 4,
                    version_fingerprint: fingerprint.clone(),
                },
                "@web",
                now,
            ),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(version_rows(&store, &record.id), 4);
    }

    #[test]
    fn web_restore_of_an_old_version_equal_to_the_head_is_written() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "global", "fact");
        let first = store.get_version(&record.id, 1).unwrap().unwrap();
        let mut edited = first.state.clone();
        edited.content.body = "two".to_string();
        let change = |action, restored_from| Change {
            action,
            device: Some("dev".to_string()),
            restored_from,
        };
        store
            .write_version(&record.id, 1, edited, &change(Action::Edit, None))
            .unwrap();
        // `ck restore 1` writes v1's state unchanged, so v3 equals v1.
        store
            .write_version(
                &record.id,
                2,
                first.state.clone(),
                &change(Action::Restore, Some(1)),
            )
            .unwrap();
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.state, first.state);

        let outcome = store
            .owner_change(
                &record.id,
                3,
                &state_fingerprint(&head.state),
                OwnerChange::Restore {
                    version: 1,
                    version_fingerprint: state_fingerprint(&first.state),
                },
                "@web",
                model::now(),
            )
            .unwrap();

        assert_eq!(outcome, OwnerOutcome::Written { version: 4 });
        let head = store.get_record(&record.id).unwrap().unwrap();
        assert_eq!(head.change.action, Action::Restore);
        assert_eq!(head.change.restored_from, Some(1));
        assert_eq!(head.state.status, Status::Confirmed);
        assert_eq!(head.state.content, first.state.content);
    }

    fn version_rows(store: &Store, id: &str) -> i64 {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM record_versions WHERE record_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
    }
    #[test]
    fn version_list_is_newest_first_with_actions() {
        let mut store = Store::open_in_memory().unwrap();
        let record = seed(&mut store, "Title", "global", "fact");
        let first = store.get_version(&record.id, 1).unwrap().unwrap();

        let mut edited = first.state.clone();
        edited.content.body = "edited".to_string();
        store
            .write_version(
                &record.id,
                1,
                edited,
                &Change {
                    action: Action::Edit,
                    device: Some("laptop".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        let head = store.get_record(&record.id).unwrap().unwrap();
        store
            .write_version(
                &record.id,
                2,
                head.state
                    .owner_confirm(Some("checked".to_string()), model::now()),
                &Change {
                    action: Action::Confirm,
                    device: Some("laptop".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        store
            .write_version(
                &record.id,
                3,
                first.state.clone(),
                &Change {
                    action: Action::Restore,
                    device: Some("laptop".to_string()),
                    restored_from: Some(1),
                },
            )
            .unwrap();

        let versions = store.version_list(&record.id).unwrap().unwrap();

        assert_eq!(
            versions.iter().map(|row| row.version).collect::<Vec<_>>(),
            vec![4, 3, 2, 1]
        );
        assert_eq!(
            versions.iter().map(|row| row.action).collect::<Vec<_>>(),
            vec![Action::Restore, Action::Confirm, Action::Edit, Action::Add]
        );
        assert_eq!(versions[0].restored_from, Some(1));
        assert_eq!(store.version_list("0123456789").unwrap(), None);
    }

    #[test]
    fn previous_schema_upgrades_with_web_tables() {
        use crate::store::schema::MIGRATIONS;

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        {
            let conn = crate::store::open_file(&path).unwrap();
            crate::store::run_migrations(&conn, &MIGRATIONS[..MIGRATIONS.len() - 1]).unwrap();
            conn.execute(
                "INSERT INTO sessions
                 (seq, harness, native_id, parent_native_id, device, cwd, repo, started_at,
                  turn_count, created_at, updated_at)
                 VALUES (1, 'claude', 's1', NULL, 'laptop', '/work', NULL,
                         '2026-12-01T10:00:00Z', 2, '2026-12-01T10:00:00Z',
                         '2026-12-01T10:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO jobs (job_type, state, session_seq, from_turn, to_turn, order_at,
                                   step, progress, attempts, failures, created_at, updated_at)
                 VALUES ('extraction', 'pending', 1, 0, 2, '2026-12-01T10:00:00Z', 'extract',
                         '{\"next_turn\":0}', 0, 0, '2026-12-01T10:00:00Z',
                         '2026-12-01T10:00:00Z')",
                [],
            )
            .unwrap();
        }

        let store = Store::open(&path).unwrap();

        let version: i64 = store
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as i64);
        let sessions: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM web_sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sessions, 0);
        let (job_type, record_id): (String, Option<String>) = store
            .conn
            .query_row("SELECT job_type, record_id FROM jobs", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(job_type, "extraction");
        assert_eq!(record_id, None);
        assert_eq!(store.job(1).unwrap().unwrap().record, None);
    }
}
