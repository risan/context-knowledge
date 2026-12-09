use jiff::Timestamp;
use rusqlite::{Transaction, TransactionBehavior, params};

use crate::extract::Progress;
use crate::model;
use crate::store::records::{Snapshot, insert_fts, insert_version, replace_derived};
use crate::store::{Store, StoreError, StoredRecord};

/// Tables whose rows exist only because of a record; `--replace` clears them.
pub const RECORD_TABLES: &[&str] = &[
    "links",
    "record_aliases",
    "records_fts",
    "record_versions",
    "records",
    "record_vectors",
    "record_usage",
];

pub struct ReadSnapshot<'a> {
    _transaction: Transaction<'a>,
}

pub struct RecordHistory {
    pub id: String,
    pub created_at: Timestamp,
    pub versions: Vec<StoredRecord>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportCounts {
    pub records: usize,
    pub versions: usize,
    pub replaced: i64,
}

#[derive(Debug)]
pub enum ImportError {
    NotEmpty(i64),
    Input(String),
    Store(StoreError),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::NotEmpty(count) => {
                write!(f, "the store already has {count} records")
            }
            ImportError::Input(message) => write!(f, "{message}"),
            ImportError::Store(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<StoreError> for ImportError {
    fn from(error: StoreError) -> ImportError {
        ImportError::Store(error)
    }
}

impl Store {
    pub fn read_snapshot(&self) -> Result<ReadSnapshot<'_>, StoreError> {
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Deferred)?;

        Ok(ReadSnapshot {
            _transaction: transaction,
        })
    }

    pub fn record_ids(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self.conn.prepare("SELECT id FROM records ORDER BY id")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }

        Ok(ids)
    }

    pub fn record_history(&self, id: &str) -> Result<Option<RecordHistory>, StoreError> {
        let Some(head) = self.get_record(id)? else {
            return Ok(None);
        };
        let created_at = head.created_at;
        let current_version = head.version;
        let mut versions = Vec::with_capacity(usize::try_from(current_version).unwrap_or(1));
        for version in 1..current_version {
            let Some(stored) = self.get_version(id, version)? else {
                return Err(StoreError::Data(format!(
                    "record {id} is missing version {version}"
                )));
            };
            versions.push(stored);
        }
        versions.push(head);

        Ok(Some(RecordHistory {
            id: id.to_string(),
            created_at,
            versions,
        }))
    }

    pub fn import_histories<I>(
        &mut self,
        histories: I,
        replace: bool,
    ) -> Result<ImportCounts, ImportError>
    where
        I: IntoIterator<Item = Result<RecordHistory, String>>,
    {
        let transaction = self
            .conn
            .unchecked_transaction()
            .map_err(StoreError::from)?;
        transaction
            .pragma_update(None, "defer_foreign_keys", true)
            .map_err(StoreError::from)?;

        let existing: i64 = transaction
            .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
            .map_err(StoreError::from)?;
        if existing > 0 && !replace {
            return Err(ImportError::NotEmpty(existing));
        }
        if replace {
            for table in RECORD_TABLES {
                transaction
                    .execute(&format!("DELETE FROM {table}"), [])
                    .map_err(StoreError::from)?;
            }
            transaction
                .execute(
                    "UPDATE usage_state SET generation = generation + 1 WHERE id = 1",
                    [],
                )
                .map_err(StoreError::from)?;
        }

        let mut counts = ImportCounts {
            records: 0,
            versions: 0,
            replaced: if replace { existing } else { 0 },
        };

        for item in histories {
            let history = item.map_err(ImportError::Input)?;
            let Some(head) = history.versions.last() else {
                return Err(ImportError::Input(format!(
                    "record {} has no versions",
                    history.id
                )));
            };
            for (index, version) in history.versions.iter().enumerate() {
                if version.version != index as i64 + 1 {
                    return Err(ImportError::Input(format!(
                        "record {} has versions out of order",
                        history.id
                    )));
                }
            }

            insert_head(&transaction, &history, head)?;
            let seq = transaction.last_insert_rowid();
            for version in &history.versions {
                let snapshot = Snapshot {
                    state: &version.state,
                    change: &version.change,
                    created_at: version.updated_at,
                };
                insert_version(&transaction, &history.id, version.version, &snapshot)?;
            }
            replace_derived(&transaction, &history.id, &head.state)?;
            insert_fts(&transaction, seq, &head.state.content)?;

            counts.records += 1;
            counts.versions += history.versions.len();
        }

        if replace {
            reset_record_work(&transaction)?;
        }

        transaction.commit().map_err(StoreError::from)?;

        Ok(counts)
    }
}

fn insert_head(
    transaction: &Transaction<'_>,
    history: &RecordHistory,
    head: &StoredRecord,
) -> Result<(), ImportError> {
    let state = &head.state;
    let content = &state.content;
    transaction
        .execute(
            "INSERT INTO records
             (id, version, kind, title, title_norm, scope, status, valid_from, valid_until,
              created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                history.id,
                head.version,
                content.kind,
                content.title,
                model::normalize_key(&content.title),
                content.scope,
                state.status.as_str(),
                content.valid_from.map(|value| value.to_string()),
                content.valid_until.map(|value| value.to_string()),
                history.created_at.to_string(),
                head.updated_at.to_string(),
            ],
        )
        .map_err(StoreError::from)?;

    Ok(())
}

fn reset_record_work(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    transaction.execute(
        "UPDATE jobs SET state = 'pending', lease = NULL, lease_expires_at = NULL,
         worker = NULL,
         progress = CASE WHEN job_type = 'extraction'
                         THEN json_set(progress, '$.admitted', json('true')) ELSE progress END
         WHERE state = 'running'",
        [],
    )?;

    let rows: Vec<(i64, String, Option<i64>)> = {
        let mut statement = transaction.prepare(
            "SELECT id, progress, session_seq FROM jobs
             WHERE state != 'done' AND step = 'judge'",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let now = model::now();
    for (id, progress_text, session_seq) in rows {
        let mut progress: Progress = serde_json::from_str(&progress_text)
            .map_err(|error| StoreError::Data(format!("invalid job progress JSON: {error}")))?;
        progress.batch = Vec::new();
        progress.decided.fill(None);
        progress.judged_against.fill(None);
        progress.judged_earlier.fill(None);
        progress.align_snapshots();
        progress.rejudges = 0;
        progress.retarget.clear();

        let _ = session_seq;
        // A job waiting for an earlier session decides when it may finalize.
        let step = if crate::store::jobs::blocked(transaction, id)? {
            "finalize"
        } else {
            crate::store::jobs::decide(transaction, None, &mut progress)?;
            "judge"
        };

        let text = serde_json::to_string(&progress)
            .map_err(|error| StoreError::Data(format!("cannot serialize progress: {error}")))?;
        transaction.execute(
            "UPDATE jobs SET progress = ?2, step = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, text, step, now.to_string()],
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ClaimedStep, JobState, ProviderOffer, StepOutcome};
    use crate::config::{JobSettings, ToolResults};
    use crate::extract::prompt::{JUDGE_SYSTEM, JudgeItem, judge_item_cost};
    use crate::extract::{Decision, Target};
    use crate::model::{
        Action, Author, Change, Harness, Link, RecordContent, RecordState, Source, Status, Turn,
    };
    use crate::store::search::SearchParams;
    use crate::store::sessions::SessionMeta;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    const T0: &str = "2026-11-01T00:00:00Z";
    const T1: &str = "2026-12-01T00:00:00Z";
    const T2: &str = "2026-12-02T00:00:00Z";
    const T3: &str = "2026-12-03T00:00:00Z";
    const REPO: &str = "github.com/acme/api";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn content(title: &str, body: &str, scope: &str) -> RecordContent {
        RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: scope.to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn add_change() -> Change {
        Change {
            action: Action::Add,
            device: Some("dev".to_string()),
            restored_from: None,
        }
    }

    fn edit_change(action: Action, restored_from: Option<i64>) -> Change {
        Change {
            action,
            device: Some("dev".to_string()),
            restored_from,
        }
    }

    fn add(store: &mut Store, title: &str, body: &str, scope: &str) -> StoredRecord {
        store
            .create_record(
                RecordState::new_from_client(content(title, body, scope), "dev", at(T1)),
                &add_change(),
            )
            .unwrap()
    }

    fn imported_history(
        id: &str,
        created_at: Timestamp,
        texts: &[(&str, &str)],
        status: Status,
    ) -> RecordHistory {
        let state = RecordState {
            content: content(texts[0].0, texts[0].1, REPO),
            status,
            sources: Vec::new(),
            links: Vec::new(),
        };
        let change = Change {
            action: Action::Add,
            device: Some("dev".to_string()),
            restored_from: None,
        };
        let versions: Vec<StoredRecord> = texts
            .iter()
            .enumerate()
            .map(|(index, (title, body))| {
                let mut state = state.clone();
                state.content = content(title, body, REPO);
                StoredRecord {
                    id: id.to_string(),
                    version: index as i64 + 1,
                    current_version: texts.len() as i64,
                    state,
                    created_at,
                    updated_at: created_at,
                    change: change.clone(),
                }
            })
            .collect();

        RecordHistory {
            id: id.to_string(),
            created_at,
            versions,
        }
    }

    fn history_of(store: &Store, id: &str) -> RecordHistory {
        store.record_history(id).unwrap().unwrap()
    }

    fn history_of_all(store: &Store, ids: &[String]) -> Vec<RecordHistory> {
        ids.iter().map(|id| history_of(store, id)).collect()
    }

    fn search(store: &Store, query: &str, history: bool) -> Vec<String> {
        store
            .search(&SearchParams {
                query: query.to_string(),
                repo: None,
                all_repos: true,
                history,
                limit: 10,
            })
            .unwrap()
            .into_iter()
            .map(|hit| hit.id)
            .collect()
    }

    // ---- store tests ----

    #[test]
    fn record_history_lists_every_version_in_order() {
        let mut store = Store::open_in_memory().unwrap();
        let record = add(&mut store, "Title", "one", "global");
        let second = store
            .write_version(
                &record.id,
                1,
                RecordState {
                    content: content("Title", "two", "global"),
                    ..record.state.clone()
                },
                &edit_change(Action::Edit, None),
            )
            .unwrap();
        let confirmed = second
            .record
            .state
            .owner_confirm(Some("ok".to_string()), at(T2));
        let third = store
            .write_version(
                &record.id,
                2,
                confirmed,
                &edit_change(Action::Confirm, None),
            )
            .unwrap();
        let first_state = store.get_version(&record.id, 1).unwrap().unwrap().state;
        let fourth = store
            .write_version(
                &record.id,
                3,
                first_state,
                &edit_change(Action::Restore, Some(1)),
            )
            .unwrap();

        let history = store.record_history(&record.id).unwrap().unwrap();

        assert_eq!(history.id, record.id);
        assert_eq!(history.created_at, fourth.record.created_at);
        assert_eq!(history.versions.len(), 4);
        for (index, version) in history.versions.iter().enumerate() {
            let expected = store
                .get_version(&record.id, index as i64 + 1)
                .unwrap()
                .unwrap();
            assert_eq!(version.version, index as i64 + 1);
            assert_eq!(version.current_version, 4);
            assert_eq!(version.created_at, expected.created_at);
            assert_eq!(version.updated_at, expected.updated_at);
            assert_eq!(version.change, expected.change);
            assert_eq!(version.state, expected.state);
        }
        assert_eq!(history.versions[2].state, third.record.state);
    }

    #[test]
    fn read_snapshot_ignores_later_commits() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        add(&mut store, "First", "one", "global");

        {
            let snapshot = store.read_snapshot().unwrap();
            let before = store.record_ids().unwrap();
            assert_eq!(before.len(), 1);

            let mut other = Store::open(&path).unwrap();
            add(&mut other, "Second", "two", "global");

            assert_eq!(store.record_ids().unwrap(), before);

            drop(snapshot);
        }

        assert_eq!(store.record_ids().unwrap().len(), 2);
    }

    #[test]
    fn import_into_empty_store_keeps_ids_versions_and_times() {
        let mut source = Store::open_in_memory().unwrap();
        let mut first = content("Alpha notes", "zephyrous content", "global");
        first.aliases = vec!["alpha alias".to_string()];
        let alpha = source
            .create_record(
                RecordState::new_from_client(first, "dev", at(T1)),
                &add_change(),
            )
            .unwrap();
        source
            .write_version(
                &alpha.id,
                1,
                RecordState {
                    content: RecordContent {
                        aliases: vec!["quokka window".to_string()],
                        ..content("Alpha notes", "zephyrous changed", "global")
                    },
                    ..alpha.state.clone()
                },
                &edit_change(Action::Edit, None),
            )
            .unwrap();
        let archived = add(&mut source, "Old", "archivedword", "global");
        let mut archived_state = archived.state.clone();
        archived_state.status = Status::Archived;
        source
            .write_version(
                &archived.id,
                1,
                archived_state,
                &edit_change(Action::Edit, None),
            )
            .unwrap();

        let ids = vec![alpha.id.clone(), archived.id.clone()];
        let histories = history_of_all(&source, &ids);
        let mut target = Store::open_in_memory().unwrap();
        let counts = target
            .import_histories(histories.into_iter().map(Ok), false)
            .unwrap();

        assert_eq!(counts.records, 2);
        assert_eq!(counts.versions, 4);

        for id in &ids {
            let head = source.get_record(id).unwrap().unwrap();
            for version in 1..=head.current_version {
                assert_eq!(
                    target.record_view(id, Some(version)).unwrap(),
                    source.record_view(id, Some(version)).unwrap(),
                    "{id} v{version}"
                );
            }
            assert_eq!(
                target.related(id).unwrap(),
                source.related(id).unwrap(),
                "{id} related"
            );
        }
        assert_eq!(target.counts().unwrap(), source.counts().unwrap());

        assert_eq!(search(&target, "zephyrous", false), vec![alpha.id.clone()]);
        let alias_hits = target
            .search(&SearchParams {
                query: "quokka window".to_string(),
                repo: None,
                all_repos: true,
                history: false,
                limit: 10,
            })
            .unwrap();
        assert_eq!(alias_hits.len(), 1);
        assert_eq!(alias_hits[0].id, alpha.id);
        assert_eq!(alias_hits[0].match_kind, crate::api::MatchKind::Alias);
        assert!(search(&target, "archivedword", false).is_empty());
        assert_eq!(
            search(&target, "archivedword", true),
            vec![archived.id.clone()]
        );
    }

    #[test]
    fn links_may_point_to_later_records() {
        let mut source = Store::open_in_memory().unwrap();
        let target = add(&mut source, "Target", "target body", REPO);
        let source_record = add(&mut source, "Source", "source body", REPO);
        let mut linked = source_record.state.clone();
        linked.links.push(Link {
            link_type: "consumes".to_string(),
            target: target.id.clone(),
        });
        source
            .write_version(
                &source_record.id,
                1,
                linked,
                &edit_change(Action::Link, None),
            )
            .unwrap();

        let histories = vec![
            history_of(&source, &source_record.id),
            history_of(&source, &target.id),
        ];
        let mut store = Store::open_in_memory().unwrap();
        store
            .import_histories(histories.into_iter().map(Ok), false)
            .unwrap();

        let related = store.related(&source_record.id).unwrap().unwrap();
        assert_eq!(related.len(), 1);
        assert_eq!(related[0].id, target.id);
    }

    #[test]
    fn non_empty_store_is_refused_without_replace() {
        let mut source = Store::open_in_memory().unwrap();
        let record = add(&mut source, "Title", "one", "global");
        let histories = vec![history_of(&source, &record.id)];

        let mut target = Store::open_in_memory().unwrap();
        add(&mut target, "Existing", "body", "global");

        let error = target
            .import_histories(histories.into_iter().map(Ok), false)
            .unwrap_err();

        assert!(matches!(error, ImportError::NotEmpty(1)), "{error:?}");
        assert_eq!(target.counts().unwrap().total, 1);
        assert!(target.get_record(&record.id).unwrap().is_none());
    }

    // ---- extraction job fixtures ----

    fn settings() -> JobSettings {
        JobSettings {
            routes: BTreeMap::new(),
            settle_minutes: 0,
            poll_secs: 1,
            step_timeout_secs: 60,
            workers: 4,
            tool_results: ToolResults::Whole,
            subagents: false,
        }
    }

    fn offers(max_input_chars: usize) -> Vec<ProviderOffer> {
        vec![ProviderOffer {
            name: "fake".to_string(),
            max_input_chars,
        }]
    }

    fn seed_session(store: &mut Store, turns: &[&str]) {
        let meta = SessionMeta {
            harness: Harness::Claude,
            native_id: "s-1".to_string(),
            parent: None,
            cwd: "/work/api".to_string(),
            repo: Some(REPO.to_string()),
            started_at: at(T1),
        };
        let turns: Vec<Turn> = turns
            .iter()
            .map(|text| Turn {
                author: Author::User,
                at: Some(at(T2)),
                text: text.to_string(),
            })
            .collect();
        store
            .append_turns("laptop", &meta, 0, &turns, at(T0))
            .unwrap();
    }

    fn finding(kind: &str, title: &str, body: &str, turn: i64, quote: &str) -> Value {
        json!({
            "kind": kind,
            "title": title,
            "body": body,
            "aliases": [],
            "valid_from": null,
            "valid_until": null,
            "links": [],
            "quotes": [{"turn": turn, "text": quote, "states_fact": false}],
        })
    }

    fn extract_output(findings: &[Value]) -> String {
        json!({"summary": "a summary", "findings": findings}).to_string()
    }

    fn judge_output(decisions: &[(usize, &str, Option<&str>)]) -> String {
        let items: Vec<Value> = decisions
            .iter()
            .map(|(finding, relation, record)| {
                json!({"finding": finding, "relation": relation, "record": record})
            })
            .collect();

        json!({"decisions": items}).to_string()
    }

    fn claim(store: &mut Store, settings: &JobSettings, offers: &[ProviderOffer]) -> ClaimedStep {
        store
            .claim_step("worker-1", offers, settings, at(T2))
            .unwrap()
            .unwrap()
    }

    fn submit(
        store: &mut Store,
        step: &ClaimedStep,
        output: &str,
        settings: &JobSettings,
    ) -> StepOutcome {
        store
            .submit_step(step.job, &step.lease, output, settings, at(T3))
            .unwrap()
    }

    struct JudgeFixture {
        store: Store,
        candidate: StoredRecord,
        settings: JobSettings,
        offers: Vec<ProviderOffer>,
        job: i64,
    }

    /// Seeds a session and candidate A, runs one extract step with findings
    /// "Alpha" (body `alpha`) and "Beta" (body `beta`) so the job waits at judge.
    fn judge_fixture(both_in_one_batch: bool) -> JudgeFixture {
        let mut store = Store::open_in_memory().unwrap();
        let candidate = add(&mut store, "Candidate", "alpha beta candidate", REPO);
        seed_session(&mut store, &["alpha claim and beta claim"]);
        let settings = settings();
        store.job_tick(&settings, at(T2)).unwrap();

        let finding_content = content("Alpha", "alpha", REPO);
        let imported_candidate = content("Candidate", "alpha beta imported content", REPO);
        let item = JudgeItem {
            finding: 0,
            content: &finding_content,
            candidates: vec![(
                "R1".to_string(),
                &imported_candidate,
                Some(Status::Confirmed),
            )],
        };
        let cost = judge_item_cost(&item);
        let max = if both_in_one_batch {
            JUDGE_SYSTEM.chars().count() + 40 + cost * 10
        } else {
            JUDGE_SYSTEM.chars().count() + 40 + cost
        };
        let judge_offers = offers(max);

        let step = claim(&mut store, &settings, &offers(100_000));
        assert_eq!(step.step, "extract");
        let output = extract_output(&[
            finding("fact", "Alpha", "alpha", 0, "alpha claim"),
            finding("fact", "Beta", "beta", 0, "beta claim"),
        ]);
        let outcome = submit(&mut store, &step, &output, &settings);
        assert_eq!(outcome.step, "judge", "{}", outcome.message);

        JudgeFixture {
            store,
            candidate,
            settings,
            offers: judge_offers,
            job: step.job,
        }
    }

    fn job_progress(store: &Store, job: i64) -> Progress {
        let text: String = store
            .conn
            .query_row("SELECT progress FROM jobs WHERE id = ?1", [job], |row| {
                row.get(0)
            })
            .unwrap();

        serde_json::from_str(&text).unwrap()
    }

    fn replace_with(fixture: &mut JudgeFixture, histories: Vec<RecordHistory>) -> ImportCounts {
        fixture
            .store
            .import_histories(histories.into_iter().map(Ok), true)
            .unwrap()
    }

    #[test]
    fn replace_revokes_leases_on_record_judgments() {
        let mut fixture = judge_fixture(false);
        let candidate_id = fixture.candidate.id.clone();
        let step = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        assert_eq!(step.step, "judge");

        replace_with(
            &mut fixture,
            vec![imported_history(
                &candidate_id,
                at(T1),
                &[("Candidate", "alpha beta imported content")],
                Status::Confirmed,
            )],
        );

        let error = fixture
            .store
            .submit_step(
                step.job,
                &step.lease,
                &judge_output(&[(0, "same", Some("R1"))]),
                &fixture.settings,
                at(T3),
            )
            .unwrap_err();
        assert!(matches!(error, StoreError::LeaseLost(_)), "{error:?}");

        let imported = fixture.store.get_record(&candidate_id).unwrap().unwrap();
        assert_eq!(imported.state.content.body, "alpha beta imported content");

        let next = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        assert_eq!(next.step, "judge");
        assert!(
            next.prompt.contains("imported content"),
            "prompt: {}",
            next.prompt
        );
    }

    #[test]
    fn replace_between_judge_batches_rejudges_cached_decisions() {
        let mut fixture = judge_fixture(false);
        let step = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        assert_eq!(step.step, "judge");
        let outcome = submit(
            &mut fixture.store,
            &step,
            &judge_output(&[(0, "same", Some("R1"))]),
            &fixture.settings,
        );
        assert_eq!(outcome.state, JobState::Pending);

        let candidate_id = fixture.candidate.id.clone();
        replace_with(
            &mut fixture,
            vec![imported_history(
                &candidate_id,
                at(T1),
                &[("Candidate", "alpha beta imported content")],
                Status::Confirmed,
            )],
        );

        let progress = job_progress(&fixture.store, fixture.job);
        assert!(progress.decided.iter().all(Option::is_none));
        assert!(progress.judged_against.iter().all(Option::is_none));
        assert!(progress.batch.is_empty());
        assert_eq!(progress.rejudges, 0);

        let next = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        assert_eq!(next.step, "judge");
        assert!(
            next.prompt.contains("imported content"),
            "prompt: {}",
            next.prompt
        );
        let progress = job_progress(&fixture.store, fixture.job);
        assert_eq!(progress.batch.first().unwrap().finding, 0);
    }

    #[test]
    fn replace_resets_failed_jobs_and_reruns_decide() {
        let mut fixture = judge_fixture(false);
        let step = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        let outcome = submit(
            &mut fixture.store,
            &step,
            &judge_output(&[(0, "same", Some("R1"))]),
            &fixture.settings,
        );
        assert_eq!(outcome.state, JobState::Pending);

        let failed_step = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        fixture
            .store
            .fail_step(
                failed_step.job,
                &failed_step.lease,
                "boom",
                &fixture.settings,
                at(T3),
            )
            .unwrap();
        let before = fixture.store.job(fixture.job).unwrap().unwrap();
        assert_eq!(before.state, JobState::Failed);
        assert!(before.retry_at.is_some());

        let candidate_id = fixture.candidate.id.clone();
        let beta_content = content("Beta", "beta", REPO);
        let beta = RecordHistory {
            id: "bbbbbbbbbb".to_string(),
            created_at: at(T1),
            versions: vec![StoredRecord {
                id: "bbbbbbbbbb".to_string(),
                version: 1,
                current_version: 1,
                state: RecordState {
                    content: beta_content,
                    status: Status::Confirmed,
                    sources: Vec::new(),
                    links: Vec::new(),
                },
                created_at: at(T1),
                updated_at: at(T1),
                change: add_change(),
            }],
        };
        replace_with(
            &mut fixture,
            vec![
                imported_history(
                    &candidate_id,
                    at(T1),
                    &[("Candidate", "alpha beta imported content")],
                    Status::Confirmed,
                ),
                beta,
            ],
        );

        let after = fixture.store.job(fixture.job).unwrap().unwrap();
        assert_eq!(after.state, JobState::Failed);
        assert_eq!(after.failures, before.failures);
        assert_eq!(after.retry_at, before.retry_at);

        let progress = job_progress(&fixture.store, fixture.job);
        assert!(progress.decided[0].is_none());
        assert_eq!(
            progress.decided[1],
            Some(Decision::Same(Target::Record("bbbbbbbbbb".to_string())))
        );
    }

    #[test]
    fn replace_import_defers_decide_for_blocked_jobs() {
        let mut fixture = judge_fixture(false);
        let step = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        let outcome = submit(
            &mut fixture.store,
            &step,
            &judge_output(&[(0, "same", Some("R1"))]),
            &fixture.settings,
        );
        assert_eq!(outcome.step, "judge");
        assert!(job_progress(&fixture.store, fixture.job).decided[0].is_some());
        let earlier = SessionMeta {
            harness: Harness::Claude,
            native_id: "s-0".to_string(),
            parent: None,
            cwd: "/work/api".to_string(),
            repo: Some(REPO.to_string()),
            started_at: at(T1),
        };
        fixture
            .store
            .append_turns(
                "laptop",
                &earlier,
                0,
                &[Turn {
                    author: Author::User,
                    at: Some(at(T1)),
                    text: "an earlier session".to_string(),
                }],
                at(T0),
            )
            .unwrap();
        fixture.store.job_tick(&fixture.settings, at(T2)).unwrap();
        let a = claim(&mut fixture.store, &fixture.settings, &offers(100_000));
        assert_ne!(a.job, fixture.job);
        let beta = RecordHistory {
            id: "bbbbbbbbbb".to_string(),
            created_at: at(T1),
            versions: vec![StoredRecord {
                id: "bbbbbbbbbb".to_string(),
                version: 1,
                current_version: 1,
                state: RecordState {
                    content: content("Beta", "beta", REPO),
                    status: Status::Confirmed,
                    sources: Vec::new(),
                    links: Vec::new(),
                },
                created_at: at(T1),
                updated_at: at(T1),
                change: add_change(),
            }],
        };
        let candidate_id = fixture.candidate.id.clone();

        replace_with(
            &mut fixture,
            vec![
                imported_history(
                    &candidate_id,
                    at(T1),
                    &[("Candidate", "alpha beta imported content")],
                    Status::Confirmed,
                ),
                beta,
            ],
        );

        let after = fixture.store.job(fixture.job).unwrap().unwrap();
        assert_eq!(after.step, "finalize");
        let progress = job_progress(&fixture.store, fixture.job);
        assert!(progress.decided.iter().all(Option::is_none), "{progress:?}");

        let a = claim(&mut fixture.store, &fixture.settings, &offers(100_000));
        assert_eq!(a.step, "extract");
        submit(
            &mut fixture.store,
            &a,
            &extract_output(&[]),
            &fixture.settings,
        );
        let judge = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        assert_eq!((judge.job, judge.step.as_str()), (fixture.job, "judge"));
        let progress = job_progress(&fixture.store, fixture.job);
        assert_eq!(
            progress.decided[1],
            Some(Decision::Same(Target::Record("bbbbbbbbbb".to_string())))
        );
    }

    #[test]
    fn replace_during_a_redo_clears_retarget() {
        let mut fixture = judge_fixture(true);
        let candidate_id = fixture.candidate.id.clone();
        let step = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        assert_eq!(step.step, "judge");
        let outcome = submit(
            &mut fixture.store,
            &step,
            &judge_output(&[(0, "changed", Some("R1")), (1, "same", Some("R2"))]),
            &fixture.settings,
        );
        assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
        let progress = job_progress(&fixture.store, fixture.job);
        assert!(!progress.retarget.is_empty());

        replace_with(
            &mut fixture,
            vec![imported_history(
                &candidate_id,
                at(T1),
                &[("Candidate", "alpha beta imported content")],
                Status::Confirmed,
            )],
        );

        let progress = job_progress(&fixture.store, fixture.job);
        assert!(progress.retarget.is_empty());

        let step = claim(&mut fixture.store, &fixture.settings, &fixture.offers);
        assert_eq!(step.step, "judge");
        let batch = job_progress(&fixture.store, fixture.job).batch;
        assert_eq!(batch.len(), 2, "batch: {batch:?}");
        let outcome = submit(
            &mut fixture.store,
            &step,
            &judge_output(&[(0, "same", Some("R1")), (1, "same", Some("R2"))]),
            &fixture.settings,
        );
        assert_eq!(outcome.state, JobState::Done);

        let view = fixture
            .store
            .record_view(&candidate_id, None)
            .unwrap()
            .unwrap();
        assert!(view.sources.iter().any(|source| matches!(
            source,
            Source::Session { harness, .. } if harness == "claude"
        )));
        assert_eq!(fixture.store.counts().unwrap().total, 1);

        // The same redo, now failing at that step: the reset keeps the failure.
        let mut failed = judge_fixture(true);
        let failed_candidate = failed.candidate.id.clone();
        let step = claim(&mut failed.store, &failed.settings, &failed.offers);
        let outcome = submit(
            &mut failed.store,
            &step,
            &judge_output(&[(0, "changed", Some("R1")), (1, "same", Some("R2"))]),
            &failed.settings,
        );
        assert_eq!(outcome.state, JobState::Pending);
        let redo_step = claim(&mut failed.store, &failed.settings, &failed.offers);
        failed
            .store
            .fail_step(
                redo_step.job,
                &redo_step.lease,
                "boom",
                &failed.settings,
                at(T3),
            )
            .unwrap();
        let before = failed.store.job(failed.job).unwrap().unwrap();
        assert_eq!(before.state, JobState::Failed);
        assert!(before.retry_at.is_some());

        replace_with(
            &mut failed,
            vec![imported_history(
                &failed_candidate,
                at(T1),
                &[("Candidate", "alpha beta imported content")],
                Status::Confirmed,
            )],
        );

        let progress = job_progress(&failed.store, failed.job);
        assert!(progress.retarget.is_empty());
        let after = failed.store.job(failed.job).unwrap().unwrap();
        assert_eq!(after.failures, before.failures);
        assert_eq!(after.retry_at, before.retry_at);
    }

    #[test]
    fn replace_swaps_records_and_keeps_devices_and_owner() {
        let mut store = Store::open_in_memory().unwrap();
        let token = store.add_device("phone").unwrap();
        store.set_owner_password_hash("hash").unwrap();
        let old = add(&mut store, "Old", "oldword", "global");

        let counts = store
            .import_histories(
                vec![Ok(imported_history(
                    "cccccccccc",
                    at(T1),
                    &[("New", "newword")],
                    Status::Confirmed,
                ))],
                true,
            )
            .unwrap();

        assert_eq!(counts.replaced, 1);
        assert!(store.get_record(&old.id).unwrap().is_none());
        assert!(search(&store, "oldword", true).is_empty());
        assert_eq!(
            store.device_for_token(&token).unwrap(),
            Some("phone".to_string())
        );
        assert_eq!(
            store.owner_password_hash().unwrap(),
            Some("hash".to_string())
        );
    }

    #[test]
    fn failed_input_rolls_back_everything() {
        let mut store = Store::open_in_memory().unwrap();
        let old = add(&mut store, "Old", "oldword", "global");
        let new = imported_history(
            "cccccccccc",
            at(T1),
            &[("New", "newword")],
            Status::Confirmed,
        );

        let error = store
            .import_histories(vec![Ok(new), Err("broken".to_string())], true)
            .unwrap_err();

        assert!(matches!(error, ImportError::Input(ref message) if message == "broken"));
        assert_eq!(store.counts().unwrap().total, 1);
        assert_eq!(store.get_record(&old.id).unwrap().unwrap().version, 1);
        assert!(store.get_record("cccccccccc").unwrap().is_none());
        assert_eq!(search(&store, "oldword", false), vec![old.id]);
    }

    #[test]
    fn orphaned_reference_rolls_back_replace() {
        let mut store = Store::open_in_memory().unwrap();
        let old = add(&mut store, "Old", "oldword", "global");
        store
            .conn
            .execute_batch(
                "CREATE TABLE test_ref (record_id TEXT NOT NULL REFERENCES records (id));",
            )
            .unwrap();
        store
            .conn
            .execute("INSERT INTO test_ref (record_id) VALUES (?1)", [&old.id])
            .unwrap();

        let error = store
            .import_histories(
                vec![Ok(imported_history(
                    "cccccccccc",
                    at(T1),
                    &[("New", "newword")],
                    Status::Confirmed,
                ))],
                true,
            )
            .unwrap_err();

        assert!(matches!(error, ImportError::Store(_)), "{error:?}");
        assert_eq!(store.get_record(&old.id).unwrap().unwrap().version, 1);
        assert!(store.get_record("cccccccccc").unwrap().is_none());
        let refs: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM test_ref", [], |row| row.get(0))
            .unwrap();
        assert_eq!(refs, 1);
    }

    #[test]
    fn every_table_is_classified() {
        let store = Store::open_in_memory().unwrap();
        let tables: Vec<String> = {
            let mut statement = store
                .conn
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .unwrap();
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap();
            rows.collect::<Result<_, _>>().unwrap()
        };
        let kept = [
            "collect_runs",
            "consolidation_changes",
            "consolidation_inputs",
            "consolidation_runs",
            "consolidation_state",
            "devices",
            "embed_queue",
            "job_failure_events",
            "jobs",
            "owner",
            "schedules",
            "session_repos",
            "session_summaries",
            "session_turns",
            "sessions",
            "usage_state",
            "web_sessions",
            "zero_result_queries",
        ];

        for table in &tables {
            if table.starts_with("sqlite_") || table.starts_with("records_fts_") {
                continue;
            }
            assert!(
                RECORD_TABLES.contains(&table.as_str()) || kept.contains(&table.as_str()),
                "unclassified table {table}"
            );
        }
        for table in RECORD_TABLES {
            assert!(
                tables.iter().any(|name| name == table),
                "{table} is missing"
            );
        }
    }
}
