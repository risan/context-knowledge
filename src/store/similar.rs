use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use crate::embedding::{Embedding, EngineState, QueryVector, Semantic, record_text};
use crate::extract::Finding;
use crate::model::{self, RecordContent, Status};
use crate::store::hybrid::fuse;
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

#[cfg(test)]
thread_local! {
    /// Calls of `candidates` on this thread, for tests that bound the work a
    /// step does.
    pub(crate) static CANDIDATE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn candidates(
    conn: &Connection,
    semantic: Option<&Semantic>,
    scope: &str,
    query: &CandidateQuery,
    limit: usize,
) -> Result<Vec<StoredRecord>, StoreError> {
    #[cfg(test)]
    CANDIDATE_CALLS.with(|calls| calls.set(calls.get() + 1));
    let mut exact = Vec::new();
    let mut exact_set = HashSet::new();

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
        if exact_set.insert(id.clone()) {
            exact.push(id);
        }
    }
    drop(statement);

    let mut keyword = Vec::new();
    let terms = search_terms(&query_text(query));
    if !terms.is_empty() {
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
            if !exact_set.contains(&id) && !keyword.contains(&id) {
                keyword.push(id);
            }
        }
    }

    let mut vector = Vec::new();
    if let Some(semantic) = semantic {
        let text = record_text(&query.title, &query.aliases.join("\n"), &query.body);
        if let QueryVector::Vector(query_vector) = semantic.passage(&text)? {
            for (id, _) in semantic.nearest(&query_vector, 16, &|candidate_scope, status, _| {
                candidate_scope == scope
                    && matches!(
                        status,
                        Status::Unverified | Status::Confirmed | Status::Conflict
                    )
            }) {
                if !exact_set.contains(&id) && !vector.contains(&id) {
                    vector.push(id);
                }
            }
        }
    }

    let mut ordered = exact;
    ordered.extend(fuse(&keyword, &vector));
    let mut records = Vec::new();
    for id in ordered {
        let Some(record) = load_record(conn, &id, None)? else {
            continue;
        };
        let allowed = record.state.content.scope == scope
            && matches!(
                record.state.status,
                Status::Unverified | Status::Confirmed | Status::Conflict
            );
        if !allowed {
            continue;
        }
        records.push(record);
        if records.len() >= limit {
            break;
        }
    }

    Ok(records)
}

pub fn fill_job_findings(
    conn: &Connection,
    semantic: Option<&Semantic>,
    findings: &[Finding],
) -> Result<(), StoreError> {
    conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS temp.job_findings USING fts5 (
            title, aliases, body,
            tokenize = 'porter unicode61 remove_diacritics 2'
        )",
    )?;
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS job_finding_vectors (
            idx INTEGER PRIMARY KEY,
            scale REAL NOT NULL,
            vector BLOB NOT NULL
        )",
    )?;
    conn.execute("DELETE FROM temp.job_findings", [])?;
    conn.execute("DELETE FROM temp.job_finding_vectors", [])?;
    let embed = semantic.filter(|semantic| semantic.state() == EngineState::Ready);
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
        if let Some(semantic) = embed {
            let text = record_text(
                &finding.content.title,
                &finding.content.aliases.join("\n"),
                &finding.content.body,
            );
            if let QueryVector::Vector(embedding) = semantic.passage(&text)? {
                conn.execute(
                    "INSERT INTO temp.job_finding_vectors (idx, scale, vector) VALUES (?1, ?2, ?3)",
                    params![
                        index as i64,
                        f64::from(embedding.scale),
                        embedding.to_blob()
                    ],
                )?;
            }
        }
    }

    Ok(())
}

pub fn job_candidates(
    conn: &Connection,
    semantic: Option<&Semantic>,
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
    for (earlier, candidate) in findings.iter().enumerate().take(index) {
        let content = &candidate.content;
        if content.scope != finding.content.scope {
            continue;
        }
        let equal = keys.contains(&model::normalize_key(&content.title))
            || content
                .aliases
                .iter()
                .any(|alias| keys.contains(&model::normalize_key(alias)));
        if equal && seen.insert(earlier) {
            results.push(earlier);
        }
    }
    // Only the equal-key group leaves the ranked lists; a finding in both lists
    // keeps both scores in the fusion.
    let equal_group = seen.clone();

    let mut keyword = Vec::new();
    let terms = search_terms(&query_text(&query));
    if !terms.is_empty() {
        let expression = terms.join(" OR ");
        let mut statement = conn.prepare(
            "SELECT rowid FROM temp.job_findings
             WHERE job_findings MATCH ?1 AND rowid < ?2
             ORDER BY bm25(job_findings, 10.0, 8.0, 1.0)",
        )?;
        let rows = statement.query_map(params![expression, index as i64], |row| {
            row.get::<_, i64>(0)
        })?;
        let mut same_scope_rows = 0;
        for row in rows {
            if same_scope_rows >= limit {
                break;
            }
            let earlier = usize::try_from(row?).unwrap_or(usize::MAX);
            if findings[earlier].content.scope != finding.content.scope {
                continue;
            }
            same_scope_rows += 1;
            if seen.insert(earlier) {
                keyword.push(earlier);
            }
        }
    }

    let mut vector = Vec::new();
    if let Some(semantic) = semantic.filter(|semantic| semantic.state() == EngineState::Ready) {
        let dims = semantic.dims().unwrap_or(0);
        let query_vector = job_finding_vector(conn, dims, index)?;
        if let Some(query_vector) = query_vector {
            let floor = semantic.min_cosine();
            let mut scored = Vec::new();
            let mut statement = conn.prepare(
                "SELECT idx, scale, vector FROM temp.job_finding_vectors WHERE idx < ?1",
            )?;
            let rows = statement.query_map(params![index as i64], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, f64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            })?;
            for row in rows {
                let (earlier, scale, blob) = row?;
                let earlier = usize::try_from(earlier).unwrap_or(usize::MAX);
                let Some(embedding) = Embedding::from_blob(&blob, scale as f32, dims) else {
                    continue;
                };
                let cosine = query_vector.cosine(&embedding);
                if cosine >= floor
                    && !equal_group.contains(&earlier)
                    && findings[earlier].content.scope == finding.content.scope
                {
                    scored.push((earlier, cosine));
                }
            }
            scored.sort_by(|left, right| {
                right
                    .1
                    .partial_cmp(&left.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| left.0.cmp(&right.0))
            });
            vector = scored
                .into_iter()
                .take(16)
                .map(|(index, _)| index)
                .collect();
        }
    }

    results.extend(fuse(&keyword, &vector));

    results.truncate(limit);

    Ok(results)
}

fn job_finding_vector(
    conn: &Connection,
    dims: usize,
    index: usize,
) -> Result<Option<Embedding>, StoreError> {
    let row = conn
        .query_row(
            "SELECT scale, vector FROM temp.job_finding_vectors WHERE idx = ?1",
            params![index as i64],
            |row| Ok((row.get::<_, f64>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    let Some((scale, blob)) = row else {
        return Ok(None);
    };

    Ok(Embedding::from_blob(&blob, scale as f32, dims))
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
            None,
            "github.com/a/x",
            &query("Widgets deploys", "on Mondays"),
            5,
        )
        .unwrap();
        assert_eq!(ids(&in_x), vec![x.id.clone()]);
        assert_ne!(x.id, y.id);

        let in_global = candidates(
            &store.conn,
            None,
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
            None,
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
            None,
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
            None,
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
        let found = candidates(&store.conn, None, "global", &alias_query, 5).unwrap();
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

        let found = candidates(&store.conn, None, "global", &exact, 5).unwrap();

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
            None,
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
            None,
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

        let found = candidates(&store.conn, None, "global", &query("!!!", ""), 5).unwrap();

        assert_eq!(ids(&found), vec![exact.id]);
    }

    #[test]
    fn quotes_and_fts_operators_in_text_are_safe() {
        let mut store = Store::open_in_memory().unwrap();
        create(&mut store, "Widgets deploys", "on Mondays");

        let found = candidates(
            &store.conn,
            None,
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

        fill_job_findings(&store.conn, None, &progress.findings).unwrap();
        assert_eq!(
            job_candidates(&store.conn, None, &progress.findings, 2, 5).unwrap(),
            vec![0]
        );
        assert!(
            job_candidates(&store.conn, None, &progress.findings, 0, 5)
                .unwrap()
                .is_empty()
        );

        // Refilling with another list replaces the rows.
        let mut other = Progress::start(0);
        finding(&mut other, "Kafka retention notes", "");
        fill_job_findings(&store.conn, None, &other.findings).unwrap();
        assert_eq!(
            job_candidates(&store.conn, None, &other.findings, 0, 5).unwrap(),
            Vec::<usize>::new()
        );
        let mut two = Progress::start(0);
        finding(&mut two, "Kafka retention notes", "kafka");
        finding(&mut two, "Kafka topics", "retention of kafka topics");
        fill_job_findings(&store.conn, None, &two.findings).unwrap();
        assert_eq!(
            job_candidates(&store.conn, None, &two.findings, 1, 5).unwrap(),
            vec![0]
        );
    }

    fn semantic(concepts: &[&[&str]]) -> std::sync::Arc<Semantic> {
        let groups: Vec<Vec<String>> = concepts
            .iter()
            .map(|group| group.iter().map(|word| word.to_string()).collect())
            .collect();

        Semantic::with_embedder(std::sync::Arc::new(
            crate::embedding::test_hash::TestHash::new(&groups),
        ))
    }

    fn embed_all(store: &mut Store, semantic: &std::sync::Arc<Semantic>) {
        store.set_semantic(std::sync::Arc::clone(semantic));
        loop {
            match store.embed_pending(semantic, 256).unwrap() {
                crate::store::vectors::EmbedRun::Applied { read: 0, .. } => break,
                crate::store::vectors::EmbedRun::Applied { .. } => continue,
                other => panic!(
                    "unexpected embed run: {}",
                    match other {
                        crate::store::vectors::EmbedRun::NoEmbedder => "no embedder",
                        crate::store::vectors::EmbedRun::Panicked(_) => "panicked",
                        crate::store::vectors::EmbedRun::Applied { .. } => "applied",
                    }
                ),
            }
        }
    }

    #[test]
    fn vector_neighbor_becomes_a_candidate() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(
            &mut store,
            "Deploy day is Monday",
            "Production deploys happen on Monday.",
        );
        let semantic = semantic(&[
            &["deploy", "deploys", "rilis", "produksi"],
            &["monday", "senin"],
            &["day", "hari"],
        ]);
        embed_all(&mut store, &semantic);
        let query = query(
            "Rilis produksi tiap Senin",
            "Rilis ke produksi dilakukan setiap hari Senin.",
        );

        let without = candidates(&store.conn, None, "global", &query, 5).unwrap();
        assert!(without.is_empty(), "{without:?}");
        let with = candidates(&store.conn, Some(&semantic), "global", &query, 5).unwrap();
        assert_eq!(ids(&with), vec![record.id]);
    }

    #[test]
    fn vector_candidates_keep_scope_and_status() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = semantic(&[
            &["deploy", "deploys", "rilis", "produksi"],
            &["monday", "senin"],
        ]);
        let scoped = create_scoped(
            &mut store,
            "Deploy day is Monday",
            "Production deploys happen on Monday.",
            "github.com/acme/widgets",
        );
        create_scoped(
            &mut store,
            "Deploy day is Monday",
            "Production deploys happen on Monday.",
            "github.com/acme/billing",
        );
        let outdated = create_scoped(
            &mut store,
            "Deploy day is Monday",
            "Production deploys happen on Monday.",
            "github.com/acme/widgets",
        );
        let outdated = set_status(&mut store, &outdated, Status::Outdated);
        embed_all(&mut store, &semantic);
        let query = query("Rilis produksi Senin", "Rilis produksi tiap Senin.");

        let found = candidates(
            &store.conn,
            Some(&semantic),
            "github.com/acme/widgets",
            &query,
            5,
        )
        .unwrap();

        assert_eq!(ids(&found), vec![scoped.id.clone()]);
        assert_ne!(outdated.id, scoped.id);
    }

    #[test]
    fn job_candidates_find_a_reworded_earlier_finding() {
        let store = Store::open_in_memory().unwrap();
        let semantic = semantic(&[
            &["deploy", "deploys", "rilis", "produksi"],
            &["monday", "senin"],
            &["day", "hari"],
        ]);
        let mut progress = Progress::start(0);
        finding(
            &mut progress,
            "Deploy day is Monday",
            "Production deploys happen on Monday.",
        );
        finding(
            &mut progress,
            "Rilis produksi tiap Senin",
            "Rilis ke produksi dilakukan setiap hari Senin.",
        );

        fill_job_findings(&store.conn, None, &progress.findings).unwrap();
        assert!(
            job_candidates(&store.conn, None, &progress.findings, 1, 5)
                .unwrap()
                .is_empty()
        );
        fill_job_findings(&store.conn, Some(&semantic), &progress.findings).unwrap();
        assert_eq!(
            job_candidates(&store.conn, Some(&semantic), &progress.findings, 1, 5).unwrap(),
            vec![0]
        );
    }

    #[test]
    fn job_candidates_fuse_a_finding_found_by_both_lists() {
        let store = Store::open_in_memory().unwrap();
        let semantic = semantic(&[&["ship", "deploy"], &["gadget", "widgets"]]);
        let mut progress = Progress::start(0);
        finding(&mut progress, "deploy widgets", "deploy widgets");
        finding(&mut progress, "ship gadget now", "ship gadget now");
        finding(&mut progress, "ship gadget", "ship gadget");

        fill_job_findings(&store.conn, Some(&semantic), &progress.findings).unwrap();
        let found = job_candidates(&store.conn, Some(&semantic), &progress.findings, 2, 5).unwrap();

        // Finding 1 shares terms and has a near vector; finding 0 only has the
        // nearest vector. Both signals of finding 1 count in the fusion.
        assert_eq!(found, vec![1, 0]);
    }

    struct PairEmbedder {
        floor: f32,
    }

    impl crate::embedding::Embedder for PairEmbedder {
        fn model_id(&self) -> &str {
            "pair"
        }

        fn dims(&self) -> usize {
            2
        }

        fn embed(&self, text: &str) -> Option<Embedding> {
            if text.contains('b') {
                Embedding::from_f32(&[0.85, 0.526_782_9])
            } else {
                Embedding::from_f32(&[1.0, 0.0])
            }
        }

        fn min_cosine(&self) -> f32 {
            self.floor
        }
    }

    #[test]
    fn job_candidates_use_the_embedder_floor() {
        let store = Store::open_in_memory().unwrap();
        let mut progress = Progress::start(0);
        finding(&mut progress, "aaa", "aaa");
        finding(&mut progress, "bbb", "bbb");
        let strict = Semantic::with_embedder(std::sync::Arc::new(PairEmbedder { floor: 0.9 }));
        let loose = Semantic::with_embedder(std::sync::Arc::new(PairEmbedder { floor: 0.1 }));
        fill_job_findings(&store.conn, Some(&strict), &progress.findings).unwrap();
        assert!(
            job_candidates(&store.conn, Some(&strict), &progress.findings, 1, 5)
                .unwrap()
                .is_empty()
        );
        fill_job_findings(&store.conn, Some(&loose), &progress.findings).unwrap();
        assert_eq!(
            job_candidates(&store.conn, Some(&loose), &progress.findings, 1, 5).unwrap(),
            vec![0]
        );
    }

    struct ThrowingQueryEmbedder(crate::embedding::test_hash::TestHash);

    impl crate::embedding::Embedder for ThrowingQueryEmbedder {
        fn model_id(&self) -> &str {
            self.0.model_id()
        }

        fn dims(&self) -> usize {
            self.0.dims()
        }

        fn embed(&self, text: &str) -> Option<Embedding> {
            self.0.embed(text)
        }

        fn embed_query(&self, _text: &str) -> Option<Embedding> {
            panic!("query embedding must not run for passages")
        }
    }

    #[test]
    fn findings_embed_as_passages() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(
            &mut store,
            "Deploy day is Monday",
            "Production deploys on Monday",
        );
        let semantic = Semantic::with_embedder(std::sync::Arc::new(ThrowingQueryEmbedder(
            crate::embedding::test_hash::TestHash::new(&[]),
        )));
        embed_all(&mut store, &semantic);
        let query = query("Deploy day is Monday", "Production deploys on Monday");

        let found = candidates(&store.conn, Some(&semantic), "global", &query, 5).unwrap();
        assert!(ids(&found).contains(&record.id));
        let mut progress = Progress::start(0);
        finding(
            &mut progress,
            "Deploy day is Monday",
            "Production deploys on Monday",
        );
        fill_job_findings(&store.conn, Some(&semantic), &progress.findings).unwrap();
        assert_eq!(semantic.state(), crate::embedding::EngineState::Ready);
    }

    #[test]
    fn strict_miss_is_a_store_error() {
        let store = Store::open_in_memory().unwrap();
        let semantic = Semantic::with_embedder(std::sync::Arc::new(
            crate::embedding::test_hash::TestHash::new(&[]),
        ));
        let mut progress = Progress::start(0);
        finding(&mut progress, "Deploy day", "deploys");
        let _guard = semantic.strict(&[]);

        let error =
            fill_job_findings(&store.conn, Some(&semantic), &progress.findings).unwrap_err();

        match error {
            StoreError::NotPrepared { job: None, text } => {
                assert_eq!(text, record_text("Deploy day", "", "deploys"))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn job_candidates_put_equal_titles_first() {
        let store = Store::open_in_memory().unwrap();
        let mut progress = Progress::start(0);
        finding(&mut progress, "Cache notes", "redis cache warmup procedure");
        finding(&mut progress, "Cache notes", "nothing shared here");
        finding(&mut progress, "Cache notes", "nothing shared here either");

        fill_job_findings(&store.conn, None, &progress.findings).unwrap();

        assert_eq!(
            job_candidates(&store.conn, None, &progress.findings, 2, 5).unwrap(),
            vec![0, 1]
        );
    }
    #[test]
    fn job_candidates_stay_in_the_finding_scope() {
        let store = Store::open_in_memory().unwrap();
        let mut progress = Progress::start(0);
        let mut scoped = |title: &str, body: &str, scope: &str| {
            let mut content = content(title, body);
            content.scope = scope.to_string();
            progress.findings.push(Finding {
                content: content.normalize().unwrap(),
                links: Vec::new(),
                quotes: Vec::new(),
                confirmed: false,
            });
        };
        scoped(
            "Deploy day is Monday",
            "production deploys on monday",
            "github.com/acme/a",
        );
        scoped(
            "Deploy day is Monday",
            "production deploys on monday",
            "github.com/acme/b",
        );
        scoped(
            "Deploy day for widgets is Friday",
            "widgets deploys happen on friday",
            "github.com/acme/a",
        );
        fill_job_findings(&store.conn, None, &progress.findings).unwrap();

        assert_eq!(
            job_candidates(&store.conn, None, &progress.findings, 1, 5).unwrap(),
            Vec::<usize>::new()
        );
        assert_eq!(
            job_candidates(&store.conn, None, &progress.findings, 2, 5).unwrap(),
            vec![0]
        );
    }
}
