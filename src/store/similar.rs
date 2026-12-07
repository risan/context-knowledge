use std::collections::HashSet;

use rusqlite::{Connection, params};

use crate::extract::Finding;
use crate::model::{self, RecordContent};
use crate::store::records::load_record;
use crate::store::search::search_terms;
use crate::store::{StoreError, StoredRecord};

pub struct CandidateQuery {
    pub title: String,
    pub aliases: Vec<String>,
    pub body: String,
}

impl CandidateQuery {
    pub fn of(content: &RecordContent) -> CandidateQuery {
        CandidateQuery {
            title: content.title.clone(),
            aliases: content.aliases.clone(),
            body: content.body.clone(),
        }
    }
}

const CANDIDATE_STATUS: &str = "r.status IN ('unverified', 'confirmed', 'conflict')";

fn query_keys(query: &CandidateQuery) -> Vec<String> {
    let mut keys = vec![model::normalize_key(&query.title)];
    for alias in &query.aliases {
        keys.push(model::normalize_key(alias));
    }
    keys.sort();
    keys.dedup();

    keys
}

fn query_text(query: &CandidateQuery) -> String {
    format!("{} {} {}", query.title, query.aliases.join(" "), query.body)
}

fn load_ids(conn: &Connection, ids: &[String]) -> Result<Vec<StoredRecord>, StoreError> {
    let mut records = Vec::new();
    for id in ids {
        if let Some(record) = load_record(conn, id, None)? {
            records.push(record);
        }
    }

    Ok(records)
}

pub fn candidates(
    conn: &Connection,
    scope: &str,
    query: &CandidateQuery,
    limit: usize,
) -> Result<Vec<StoredRecord>, StoreError> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();

    // One exact group, newest first across every key (C6), before the limit.
    let keys = serde_json::to_string(&query_keys(query))
        .map_err(|error| StoreError::Data(format!("cannot serialize candidate keys: {error}")))?;
    let mut statement = conn.prepare(&format!(
        "SELECT r.id FROM records r
         WHERE r.scope = ?1 AND {CANDIDATE_STATUS}
           AND (r.title_norm IN (SELECT value FROM json_each(?2))
                OR EXISTS (SELECT 1 FROM record_aliases a
                           WHERE a.record_id = r.id
                             AND a.alias_norm IN (SELECT value FROM json_each(?2))))
         ORDER BY r.updated_at DESC, r.seq
         LIMIT 64"
    ))?;
    let rows = statement.query_map(params![scope, keys], |row| row.get::<_, String>(0))?;
    for row in rows {
        let id = row?;
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }

    let terms = search_terms(&query_text(query));
    if ids.len() < limit && !terms.is_empty() {
        let expression = terms.join(" OR ");
        let mut statement = conn.prepare(&format!(
            "SELECT r.id FROM records_fts JOIN records r ON r.seq = records_fts.rowid
             WHERE records_fts MATCH ?1 AND r.scope = ?2 AND {CANDIDATE_STATUS}
             ORDER BY bm25(records_fts, 10.0, 8.0, 1.0)
             LIMIT 16"
        ))?;
        let rows =
            statement.query_map(params![expression, scope], |row| row.get::<_, String>(0))?;
        for row in rows {
            let id = row?;
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }

    ids.truncate(limit);

    load_ids(conn, &ids)
}

pub fn fill_job_findings(conn: &Connection, findings: &[Finding]) -> Result<(), StoreError> {
    conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS temp.job_findings USING fts5 (
            title, aliases, body,
            tokenize = 'porter unicode61 remove_diacritics 2'
        )",
    )?;
    conn.execute("DELETE FROM temp.job_findings", [])?;
    for (index, finding) in findings.iter().enumerate() {
        conn.execute(
            "INSERT INTO temp.job_findings (rowid, title, aliases, body) VALUES (?1, ?2, ?3, ?4)",
            params![
                index as i64,
                finding.content.title,
                finding.content.aliases.join("\n"),
                finding.content.body
            ],
        )?;
    }

    Ok(())
}

pub fn job_candidates(
    conn: &Connection,
    findings: &[Finding],
    index: usize,
    limit: usize,
) -> Result<Vec<usize>, StoreError> {
    let Some(finding) = findings.get(index) else {
        return Ok(Vec::new());
    };
    let query = CandidateQuery::of(&finding.content);
    let keys: HashSet<String> = query_keys(&query).into_iter().collect();

    let mut results = Vec::new();
    let mut seen = HashSet::new();
    for (earlier, finding) in findings.iter().enumerate().take(index) {
        let content = &finding.content;
        let equal = keys.contains(&model::normalize_key(&content.title))
            || content
                .aliases
                .iter()
                .any(|alias| keys.contains(&model::normalize_key(alias)));
        if equal && seen.insert(earlier) {
            results.push(earlier);
        }
    }

    let terms = search_terms(&query_text(&query));
    if results.len() < limit && !terms.is_empty() {
        let expression = terms.join(" OR ");
        let mut statement = conn.prepare(
            "SELECT rowid FROM temp.job_findings
             WHERE job_findings MATCH ?1 AND rowid < ?2
             ORDER BY bm25(job_findings, 10.0, 8.0, 1.0)
             LIMIT ?3",
        )?;
        let rows = statement.query_map(params![expression, index as i64, limit as i64], |row| {
            row.get::<_, i64>(0)
        })?;
        for row in rows {
            let earlier = usize::try_from(row?).unwrap_or(usize::MAX);
            if seen.insert(earlier) {
                results.push(earlier);
            }
        }
    }

    results.truncate(limit);

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{Finding, Progress};
    use crate::model::{Action, Author, Change, Quote, RecordState, Status};
    use crate::store::Store;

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

    fn change(action: Action) -> Change {
        Change {
            action,
            device: Some("dev".to_string()),
            restored_from: None,
        }
    }

    fn create(store: &mut Store, title: &str, body: &str) -> StoredRecord {
        create_content(store, content(title, body))
    }

    fn create_content(store: &mut Store, content: RecordContent) -> StoredRecord {
        store
            .create_record(
                RecordState::new_from_client(content, "dev", model::now()),
                &change(Action::Add),
            )
            .unwrap()
    }

    fn create_scoped(store: &mut Store, title: &str, body: &str, scope: &str) -> StoredRecord {
        let mut content = content(title, body);
        content.scope = scope.to_string();

        create_content(store, content)
    }

    fn set_status(store: &mut Store, record: &StoredRecord, status: Status) -> StoredRecord {
        let mut state = record.state.clone();
        state.status = status;

        store
            .write_version(&record.id, record.version, state, &change(Action::Edit))
            .unwrap()
            .record
    }

    fn query(title: &str, body: &str) -> CandidateQuery {
        CandidateQuery {
            title: title.to_string(),
            aliases: Vec::new(),
            body: body.to_string(),
        }
    }

    fn ids(records: &[StoredRecord]) -> Vec<String> {
        records.iter().map(|record| record.id.clone()).collect()
    }

    fn finding(progress: &mut Progress, title: &str, body: &str) {
        progress.findings.push(Finding {
            content: content(title, body).normalize().unwrap(),
            links: Vec::new(),
            quotes: vec![Quote {
                author: Author::User,
                at: None,
                text: "quote".to_string(),
            }],
            confirmed: false,
        });
    }

    #[test]
    fn candidates_are_limited_to_the_exact_scope() {
        let mut store = Store::open_in_memory().unwrap();
        let x = create_scoped(
            &mut store,
            "Widgets deploys",
            "on Mondays",
            "github.com/a/x",
        );
        let y = create_scoped(
            &mut store,
            "Widgets deploys",
            "on Mondays",
            "github.com/a/y",
        );
        let global = create(&mut store, "Widgets deploys", "on Mondays");

        let in_x = candidates(
            &store.conn,
            "github.com/a/x",
            &query("Widgets deploys", "on Mondays"),
            5,
        )
        .unwrap();
        assert_eq!(ids(&in_x), vec![x.id.clone()]);
        assert_ne!(x.id, y.id);

        let in_global = candidates(
            &store.conn,
            "global",
            &query("Widgets deploys", "on Mondays"),
            5,
        )
        .unwrap();
        assert_eq!(ids(&in_global), vec![global.id.clone()]);
    }

    #[test]
    fn outdated_and_archived_records_are_not_candidates() {
        let mut store = Store::open_in_memory().unwrap();
        let outdated = create(&mut store, "Widgets deploys", "on Mondays");
        let outdated = set_status(&mut store, &outdated, Status::Outdated);
        let archived = create(&mut store, "Widgets deploys", "on Tuesdays");
        let archived = set_status(&mut store, &archived, Status::Archived);

        assert_eq!(outdated.state.status, Status::Outdated);
        assert_eq!(archived.state.status, Status::Archived);

        let found = candidates(
            &store.conn,
            "global",
            &query("Widgets deploys", "on Mondays"),
            5,
        )
        .unwrap();
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn conflict_records_are_candidates() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Widgets deploys", "on Mondays");
        let record = set_status(&mut store, &record, Status::Conflict);

        let found = candidates(
            &store.conn,
            "global",
            &query("Widgets deploys", "on Mondays"),
            5,
        )
        .unwrap();

        assert_eq!(ids(&found), vec![record.id]);
    }

    #[test]
    fn exact_title_or_alias_comes_first() {
        let mut store = Store::open_in_memory().unwrap();
        let weak = create(&mut store, "Notes", "widgets deploys widgets widgets");
        let exact = create(&mut store, "Widgets deploys", "unrelated words");

        let found = candidates(
            &store.conn,
            "global",
            &query("Widgets deploys", "nothing"),
            5,
        )
        .unwrap();
        assert_eq!(found[0].id, exact.id);
        assert!(found.iter().any(|record| record.id == weak.id));

        let mut aliased = content("Different title", "unrelated");
        aliased.aliases = vec!["deploy policy".to_string()];
        let aliased = create_content(&mut store, aliased);
        let mut alias_query = query("Deploy policy", "nothing");
        alias_query.aliases = vec!["deploy policy".to_string()];
        let found = candidates(&store.conn, "global", &alias_query, 5).unwrap();
        assert_eq!(found[0].id, aliased.id);
    }

    #[test]
    fn exact_group_is_ranked_newest_first_across_keys() {
        let mut store = Store::open_in_memory().unwrap();
        let base: jiff::Timestamp = "2026-11-01T00:00:00Z".parse().unwrap();
        let create_at = |store: &mut Store, title: &str, minutes: i64| {
            let now = base + jiff::SignedDuration::from_mins(minutes);
            let state = RecordState::new_from_client(content(title, "body"), "dev", now);
            crate::store::records::create_record_tx(&store.conn, state, &change(Action::Add), now)
                .unwrap()
        };
        for minute in 0..5 {
            create_at(&mut store, "aaa key", minute);
        }
        let newest = create_at(&mut store, "Zeta port", 60);
        let mut exact = query("Zeta port", "nothing");
        exact.aliases = vec!["aaa key".to_string()];

        let found = candidates(&store.conn, "global", &exact, 5).unwrap();

        assert_eq!(found.len(), 5);
        assert_eq!(found[0].id, newest);
    }

    #[test]
    fn keyword_overlap_finds_a_reworded_record() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(
            &mut store,
            "Deploy day for widgets is Friday",
            "we deploy then",
        );

        let found = candidates(
            &store.conn,
            "global",
            &query(
                "Widgets deploys run on Mondays",
                "deploys of the widgets service",
            ),
            5,
        )
        .unwrap();

        assert_eq!(ids(&found), vec![record.id]);
    }

    #[test]
    fn at_most_limit_and_no_duplicates() {
        let mut store = Store::open_in_memory().unwrap();
        for index in 0..10 {
            create(
                &mut store,
                "Widgets deploy note",
                &format!("widgets {index}"),
            );
        }
        let exact = create(&mut store, "Widgets deploy", "widgets deploy");

        let found = candidates(
            &store.conn,
            "global",
            &query("Widgets deploy", "widgets deploy"),
            5,
        )
        .unwrap();

        assert_eq!(found.len(), 5);
        let unique: HashSet<&String> = found.iter().map(|record| &record.id).collect();
        assert_eq!(unique.len(), 5);
        assert_eq!(found[0].id, exact.id);
    }

    #[test]
    fn no_terms_gives_only_exact_matches() {
        let mut store = Store::open_in_memory().unwrap();
        let exact = create(&mut store, "!!!", "???");
        create(&mut store, "Widgets deploys", "on Mondays");

        let found = candidates(&store.conn, "global", &query("!!!", ""), 5).unwrap();

        assert_eq!(ids(&found), vec![exact.id]);
    }

    #[test]
    fn quotes_and_fts_operators_in_text_are_safe() {
        let mut store = Store::open_in_memory().unwrap();
        create(&mut store, "Widgets deploys", "on Mondays");

        let found = candidates(
            &store.conn,
            "global",
            &query("NEAR(\"a\" OR b) -x*", "quote \" and * and -"),
            5,
        )
        .unwrap();

        assert!(found.len() <= 5);
    }

    #[test]
    fn job_candidates_rank_only_earlier_findings() {
        let store = Store::open_in_memory().unwrap();
        let mut progress = Progress::start(0);
        finding(&mut progress, "Widgets deploys run on Mondays", "");
        finding(&mut progress, "Billing batch runs nightly", "");
        finding(&mut progress, "Deploy day for widgets is Friday", "");

        fill_job_findings(&store.conn, &progress.findings).unwrap();
        assert_eq!(
            job_candidates(&store.conn, &progress.findings, 2, 5).unwrap(),
            vec![0]
        );
        assert!(
            job_candidates(&store.conn, &progress.findings, 0, 5)
                .unwrap()
                .is_empty()
        );

        // Refilling with another list replaces the rows.
        let mut other = Progress::start(0);
        finding(&mut other, "Kafka retention notes", "");
        fill_job_findings(&store.conn, &other.findings).unwrap();
        assert_eq!(
            job_candidates(&store.conn, &other.findings, 0, 5).unwrap(),
            Vec::<usize>::new()
        );
        let mut two = Progress::start(0);
        finding(&mut two, "Kafka retention notes", "kafka");
        finding(&mut two, "Kafka topics", "retention of kafka topics");
        fill_job_findings(&store.conn, &two.findings).unwrap();
        assert_eq!(
            job_candidates(&store.conn, &two.findings, 1, 5).unwrap(),
            vec![0]
        );
    }

    #[test]
    fn job_candidates_put_equal_titles_first() {
        let store = Store::open_in_memory().unwrap();
        let mut progress = Progress::start(0);
        finding(&mut progress, "Cache notes", "redis cache warmup procedure");
        finding(&mut progress, "Cache notes", "nothing shared here");
        finding(&mut progress, "Cache notes", "nothing shared here either");

        fill_job_findings(&store.conn, &progress.findings).unwrap();

        assert_eq!(
            job_candidates(&store.conn, &progress.findings, 2, 5).unwrap(),
            vec![0, 1]
        );
    }
}
