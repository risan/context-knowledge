use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};

use crate::api::{MatchKind, SearchHit};
use crate::embedding::{Embedding, EngineState, QueryVector};
use crate::ids;
use crate::model::{self, Status};
use crate::store::search::{
    ExactGroup, FILTER, REPO_BOOST, RowTuple, SCOPE_RANK, build_hit, clean_snippet, row_tuple,
    search_terms,
};
use crate::store::{Store, StoreError};

use super::search::SearchParams;

pub const RRF_K: f64 = 20.0;
pub const VECTOR_WEIGHT: f64 = 3.0;
pub const FUSED_CANDIDATES: usize = 50;
pub const OR_TERM_MAX_DOCS: i64 = 1_000;

pub struct SearchOutcome {
    pub hits: Vec<SearchHit>,
    pub fallback: Option<String>,
}

/// Reciprocal rank fusion of a keyword and a vector list. Ties go to the better
/// keyword rank, then the item.
pub fn fuse<T: Clone + Eq + std::hash::Hash + Ord>(keyword: &[T], vector: &[T]) -> Vec<T> {
    let mut scores: HashMap<&T, (f64, Option<usize>)> = HashMap::new();
    for (rank, item) in keyword.iter().enumerate() {
        let entry = scores.entry(item).or_insert((0.0, None));
        entry.0 += 1.0 / (RRF_K + (rank + 1) as f64);
        entry.1 = Some(rank);
    }
    for (rank, item) in vector.iter().enumerate() {
        let entry = scores.entry(item).or_insert((0.0, None));
        entry.0 += VECTOR_WEIGHT / (RRF_K + (rank + 1) as f64);
    }
    let mut fused: Vec<(&T, f64, Option<usize>)> = scores
        .into_iter()
        .map(|(item, (score, keyword_rank))| (item, score, keyword_rank))
        .collect();
    fused.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| match (left.2, right.2) {
                (Some(left), Some(right)) => left.cmp(&right),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| left.0.cmp(right.0))
    });

    fused.into_iter().map(|(item, _, _)| item.clone()).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Freshness {
    Current,
    Stale,
}

impl Freshness {
    fn condition(self) -> &'static str {
        const CURRENT: &str = "r.status IN ('unverified', 'confirmed', 'conflict') AND (r.valid_until IS NULL OR julianday(r.valid_until) >= julianday(?5))";
        const STALE: &str = "NOT (r.status IN ('unverified', 'confirmed', 'conflict') AND (r.valid_until IS NULL OR julianday(r.valid_until) >= julianday(?5)))";

        match self {
            Freshness::Current => CURRENT,
            Freshness::Stale => STALE,
        }
    }

    fn matches(self, status: Status, valid_until: Option<Timestamp>, now: Timestamp) -> bool {
        let current = matches!(
            status,
            Status::Unverified | Status::Confirmed | Status::Conflict
        ) && valid_until.is_none_or(|until| until >= now);

        match self {
            Freshness::Current => current,
            Freshness::Stale => !current,
        }
    }
}

struct Fetched {
    id: String,
    seq: i64,
    row: RowTuple,
    body: String,
    expression: Option<String>,
}

struct CandidateRows {
    current: Vec<Fetched>,
    stale: Vec<Fetched>,
}

impl Store {
    pub fn search_hybrid(
        &self,
        params: &SearchParams,
        now: Timestamp,
    ) -> Result<SearchOutcome, StoreError> {
        self.search_hybrid_with_max(params, now, OR_TERM_MAX_DOCS, None)
    }

    pub fn search_hybrid_with(
        &self,
        params: &SearchParams,
        now: Timestamp,
        query: QueryVector,
    ) -> Result<SearchOutcome, StoreError> {
        self.search_hybrid_with_max(params, now, OR_TERM_MAX_DOCS, Some(query))
    }

    fn search_hybrid_with_max(
        &self,
        params: &SearchParams,
        now: Timestamp,
        max_docs: i64,
        given: Option<QueryVector>,
    ) -> Result<SearchOutcome, StoreError> {
        let _snapshot = self.read_snapshot()?;
        let limit = params.limit.max(1);
        let trimmed = params.query.trim();
        let mut hits = Vec::new();
        let mut seen = HashSet::new();

        let lowercase = trimmed.to_lowercase();
        if ids::is_valid_id(&lowercase) {
            self.exact_group(
                ExactGroup::Id,
                MatchKind::Id,
                &lowercase,
                params,
                limit,
                &mut hits,
                &mut seen,
            )?;
        }
        let normalized = model::normalize_key(trimmed);
        if hits.len() < limit && !normalized.is_empty() {
            self.exact_group(
                ExactGroup::Title,
                MatchKind::Title,
                &normalized,
                params,
                limit,
                &mut hits,
                &mut seen,
            )?;
            if hits.len() < limit {
                self.exact_group(
                    ExactGroup::Alias,
                    MatchKind::Alias,
                    &normalized,
                    params,
                    limit,
                    &mut hits,
                    &mut seen,
                )?;
            }
        }

        let Some(semantic) = self.semantic.as_ref() else {
            return Ok(SearchOutcome {
                hits: self.search(params)?,
                fallback: Some("no embedding engine is attached to this store".to_string()),
            });
        };
        let query = match given.unwrap_or_else(|| semantic.query(trimmed)) {
            QueryVector::Vector(vector) => vector,
            QueryVector::NoTokens => {
                return Ok(SearchOutcome {
                    hits: self.search(params)?,
                    fallback: Some("the query has no words the embedding model knows".to_string()),
                });
            }
            QueryVector::NotReady(reason) => {
                return Ok(SearchOutcome {
                    hits: self.search(params)?,
                    fallback: Some(reason),
                });
            }
        };
        if semantic.state() != EngineState::Ready {
            return Ok(SearchOutcome {
                hits: self.search(params)?,
                fallback: Some(semantic.reason()),
            });
        }
        hits.truncate(limit);
        if hits.len() >= limit {
            return Ok(SearchOutcome {
                hits,
                fallback: None,
            });
        }

        let room = limit - hits.len();
        let terms = search_terms(trimmed);
        let or_terms = self.or_terms(&terms, max_docs)?;
        let exact: HashSet<String> = seen.iter().cloned().collect();
        let mut hints: HashMap<String, String> = HashMap::new();

        // Rows are fetched in fused order only until they cover `room`: the
        // rows after that are never chosen.
        let current = self.group_candidates(
            params,
            &query,
            &terms,
            &or_terms,
            Freshness::Current,
            room,
            now,
            &seen,
            &exact,
            &mut hints,
        )?;
        for fetched in current.current.iter().chain(&current.stale) {
            seen.insert(fetched.id.clone());
        }

        let mut stale_rows = Vec::new();
        let mut stale_current = Vec::new();
        if current.current.len() < room {
            let stale = self.group_candidates(
                params,
                &query,
                &terms,
                &or_terms,
                Freshness::Stale,
                room - current.current.len(),
                now,
                &seen,
                &exact,
                &mut hints,
            )?;
            stale_rows = stale.stale;
            stale_current = stale.current;
        }

        let mut current_stale = current.stale;
        for fetched in current_stale.iter_mut() {
            if let Some(expression) = hints.get(&fetched.id) {
                fetched.expression = Some(expression.clone());
            }
        }

        let mut chosen = Vec::new();
        let mut taken = HashSet::new();
        for fetched in current
            .current
            .into_iter()
            .chain(stale_current)
            .chain(stale_rows)
            .chain(current_stale)
        {
            if chosen.len() >= room {
                break;
            }
            if taken.insert(fetched.id.clone()) {
                chosen.push(fetched);
            }
        }
        for fetched in chosen {
            hits.push(self.hit_of(fetched)?);
        }

        Ok(SearchOutcome {
            hits,
            fallback: None,
        })
    }

    fn or_terms(&self, terms: &[String], max: i64) -> Result<Vec<String>, StoreError> {
        if terms.len() < 2 {
            return Ok(Vec::new());
        }
        let mut kept = Vec::new();
        let mut statement = self.conn.prepare(
            "SELECT COUNT(*) FROM (SELECT 1 FROM records_fts WHERE records_fts MATCH ?1 LIMIT ?2)",
        )?;
        for term in terms {
            let count: i64 = statement.query_row(params![term, max + 1], |row| row.get(0))?;
            if count <= max {
                kept.push(term.clone());
            }
        }

        Ok(kept)
    }

    #[allow(clippy::too_many_arguments)]
    fn group_candidates(
        &self,
        params: &SearchParams,
        query: &Embedding,
        terms: &[String],
        or_terms: &[String],
        freshness: Freshness,
        need: usize,
        now: Timestamp,
        seen: &HashSet<String>,
        exact: &HashSet<String>,
        hints: &mut HashMap<String, String>,
    ) -> Result<CandidateRows, StoreError> {
        let mut keyword: Vec<String> = Vec::new();
        let mut expressions: HashMap<String, String> = HashMap::new();
        if !terms.is_empty() {
            let expression = terms.join(" ");
            self.keyword_ids(
                params,
                &expression,
                freshness,
                now,
                seen,
                exact,
                &mut keyword,
                &mut expressions,
                hints,
            )?;
            if keyword.len() < FUSED_CANDIDATES && !or_terms.is_empty() {
                let or_expression = or_terms.join(" OR ");
                self.keyword_ids(
                    params,
                    &or_expression,
                    freshness,
                    now,
                    seen,
                    exact,
                    &mut keyword,
                    &mut expressions,
                    hints,
                )?;
            }
            // Both tiers together give at most one budget of keyword candidates.
            keyword.truncate(FUSED_CANDIDATES);
        }

        let repo = params.repo.clone();
        let all_repos = params.all_repos;
        let history = params.history;
        let accept = |scope: &str, status: Status, valid_until: Option<Timestamp>| {
            (scope == "global" || Some(scope) == repo.as_deref() || all_repos)
                && (history || status != Status::Archived)
                && freshness.matches(status, valid_until, now)
        };
        let vector: Vec<String> = self
            .semantic
            .as_ref()
            .map(|semantic| semantic.nearest(query, FUSED_CANDIDATES + seen.len(), &accept))
            .unwrap_or_default()
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| !seen.contains(id) && !exact.contains(id))
            .take(FUSED_CANDIDATES)
            .collect();

        let mut rows = CandidateRows {
            current: Vec::new(),
            stale: Vec::new(),
        };
        for id in fuse(&keyword, &vector) {
            let Some((tuple, seq, body)) = self.fetch_candidate(params, &id)? else {
                continue;
            };
            let status = Status::parse(&tuple.2)
                .ok_or_else(|| StoreError::Data(format!("unknown record status {:?}", tuple.2)))?;
            let valid_until = parse_valid_until(&tuple.8)?;
            let group = if freshness_of(status, valid_until, now) {
                Freshness::Current
            } else {
                Freshness::Stale
            };
            let expression = expressions.get(&id).cloned();
            let fetched = Fetched {
                id,
                seq,
                row: tuple,
                body,
                expression,
            };
            match group {
                Freshness::Current => rows.current.push(fetched),
                Freshness::Stale => rows.stale.push(fetched),
            }
            // Current rows come first in the answer, so later ones add nothing.
            if rows.current.len() >= need {
                break;
            }
        }

        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    fn keyword_ids(
        &self,
        params: &SearchParams,
        expression: &str,
        freshness: Freshness,
        now: Timestamp,
        seen: &HashSet<String>,
        exact: &HashSet<String>,
        keyword: &mut Vec<String>,
        expressions: &mut HashMap<String, String>,
        hints: &mut HashMap<String, String>,
    ) -> Result<(), StoreError> {
        let sql = format!(
            "SELECT r.id FROM records_fts JOIN records r ON r.seq = records_fts.rowid
             WHERE records_fts MATCH ?1 AND {FILTER} AND {}
             ORDER BY bm25(records_fts, 10.0, 8.0, 1.0) * (CASE WHEN r.scope = ?2 THEN ?6 ELSE 1.0 END),
                      {SCOPE_RANK}, r.updated_at DESC
             LIMIT ?7",
            freshness.condition()
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                expression,
                params.repo,
                params.all_repos as i64,
                params.history as i64,
                now.to_string(),
                REPO_BOOST,
                // `seen` holds the exact ids too; the rows it leaves out are
                // refilled, so the budget goes to new records (C5).
                (FUSED_CANDIDATES + seen.len()) as i64
            ],
            |row| row.get::<_, String>(0),
        )?;
        let mut found = Vec::new();
        for row in rows {
            found.push(row?);
        }
        drop(statement);
        let mut added = 0;
        for id in found {
            if seen.contains(&id) {
                hints.insert(id, expression.to_string());
                continue;
            }
            if exact.contains(&id) || added == FUSED_CANDIDATES {
                continue;
            }
            if !expressions.contains_key(&id) {
                added += 1;
                expressions.insert(id.clone(), expression.to_string());
                keyword.push(id);
            }
        }

        Ok(())
    }

    fn fetch_candidate(
        &self,
        params: &SearchParams,
        id: &str,
    ) -> Result<Option<(RowTuple, i64, String)>, StoreError> {
        let sql = format!(
            "SELECT r.id, r.version, r.status, r.scope, r.kind, r.title, fts.body,
                    r.valid_from, r.valid_until, r.seq
             FROM records r JOIN records_fts fts ON fts.rowid = r.seq
             WHERE r.id = ?1 AND {FILTER}"
        );
        let mut statement = self.conn.prepare_cached(&sql)?;
        let row = statement
            .query_row(
                params![
                    id,
                    params.repo,
                    params.all_repos as i64,
                    params.history as i64
                ],
                |row| {
                    let tuple = row_tuple(row)?;
                    let body: String = row.get(6)?;
                    let seq: i64 = row.get(9)?;

                    Ok((tuple, seq, body))
                },
            )
            .optional()?;

        Ok(row)
    }

    fn hit_of(&self, fetched: Fetched) -> Result<SearchHit, StoreError> {
        match &fetched.expression {
            Some(expression) => {
                let snippet: String = self.conn.query_row(
                    "SELECT snippet(records_fts, 2, '', '', '…', 16)
                     FROM records_fts WHERE records_fts MATCH ?1 AND rowid = ?2",
                    params![expression, fetched.seq],
                    |row| row.get(0),
                )?;
                let mut hit = build_hit(fetched.row, MatchKind::Keyword)?;
                hit.snippet = clean_snippet(&snippet);

                Ok(hit)
            }
            None => {
                let body = fetched.body;
                let mut hit = build_hit(fetched.row, MatchKind::Semantic)?;
                hit.snippet = clean_snippet(&body);

                Ok(hit)
            }
        }
    }
}

fn parse_valid_until(text: &Option<String>) -> Result<Option<Timestamp>, StoreError> {
    match text {
        Some(text) => Ok(Some(text.parse::<Timestamp>().map_err(|error| {
            StoreError::Data(format!("invalid valid_until {text:?}: {error}"))
        })?)),
        None => Ok(None),
    }
}

fn freshness_of(status: Status, valid_until: Option<Timestamp>, now: Timestamp) -> bool {
    Freshness::Current.matches(status, valid_until, now)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::embedding::Semantic;
    use crate::embedding::test_hash::TestHash;
    use crate::model::{Action, Change, RecordContent, RecordState};
    use crate::store::StoredRecord;
    use crate::store::vectors::EmbedRun;

    fn test_hash() -> Arc<Semantic> {
        Semantic::with_embedder(Arc::new(TestHash::new(&[])))
    }

    fn semantic_for(concepts: &[&[&str]]) -> Arc<Semantic> {
        let groups: Vec<Vec<String>> = concepts
            .iter()
            .map(|group| group.iter().map(|word| word.to_string()).collect())
            .collect();

        Semantic::with_embedder(Arc::new(TestHash::new(&groups)))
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

    fn create(store: &mut Store, title: &str, body: &str, scope: &str) -> StoredRecord {
        store
            .create_record(
                RecordState::new_from_client(content(title, body, scope), "dev", model::now()),
                &Change {
                    action: Action::Add,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap()
    }

    fn set_status(store: &mut Store, record: &StoredRecord, status: Status) {
        let mut state = record.state.clone();
        state.status = status;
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

    fn params(query: &str, repo: Option<&str>) -> SearchParams {
        SearchParams {
            query: query.to_string(),
            repo: repo.map(|value| value.to_string()),
            all_repos: false,
            history: false,
            limit: 5,
        }
    }

    fn ids(hits: &[SearchHit]) -> Vec<String> {
        hits.iter().map(|hit| hit.id.clone()).collect()
    }

    #[test]
    fn paraphrase_without_shared_terms_is_found() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = semantic_for(&[
            &["deploy", "ship", "release"],
            &["widgets", "gadget"],
            &["monday", "senin"],
        ]);
        store.set_semantic(Arc::clone(&semantic));
        let record = create(
            &mut store,
            "Widgets deploys run on Mondays",
            "Production deploys happen on Mondays",
            "global",
        );
        drain(&mut store, &semantic);
        let query = params("ship gadget senin", None);

        assert!(store.search(&query).unwrap().is_empty());
        let outcome = store.search_hybrid(&query, model::now()).unwrap();

        assert_eq!(outcome.fallback, None);
        let hit = outcome
            .hits
            .iter()
            .find(|hit| hit.id == record.id)
            .expect("the paraphrase is found");
        assert_eq!(hit.match_kind, MatchKind::Semantic);
        assert!(ids(&outcome.hits).len() <= 5);
    }

    #[test]
    fn other_repo_record_is_never_returned() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        create(&mut store, "Deploy notes", "widgets deploy", "global");
        let other = create(
            &mut store,
            "Deploy notes",
            "widgets deploy",
            "github.com/acme/billing",
        );
        drain(&mut store, &semantic);

        let hits = store
            .search_hybrid(
                &params("widgets deploy", Some("github.com/acme/widgets")),
                model::now(),
            )
            .unwrap()
            .hits;
        assert!(hits.iter().all(|hit| hit.id != other.id), "{hits:?}");
        assert_eq!(hits.len(), 1);

        let mut all = params("widgets deploy", Some("github.com/acme/widgets"));
        all.all_repos = true;
        let hits = store.search_hybrid(&all, model::now()).unwrap().hits;
        assert!(hits.iter().any(|hit| hit.id == other.id), "{hits:?}");
    }

    #[test]
    fn archived_needs_history() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        let record = create(&mut store, "Old notes", "widgets deploy", "global");
        set_status(&mut store, &record, Status::Archived);
        drain(&mut store, &semantic);

        let hits = store
            .search_hybrid(&params("widgets deploy", None), model::now())
            .unwrap()
            .hits;
        assert!(hits.is_empty(), "{hits:?}");

        let mut history = params("widgets deploy", None);
        history.history = true;
        let hits = store.search_hybrid(&history, model::now()).unwrap().hits;
        assert_eq!(ids(&hits), vec![record.id]);
    }

    #[test]
    fn lagging_index_metadata_cannot_leak() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        let record = create(&mut store, "Old notes", "widgets deploy", "global");
        drain(&mut store, &semantic);
        set_status(&mut store, &record, Status::Archived);

        let hits = store
            .search_hybrid(&params("widgets deploy", None), model::now())
            .unwrap()
            .hits;

        assert!(hits.is_empty(), "{hits:?}");
    }

    #[test]
    fn exact_groups_stay_first() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        let exact = create(
            &mut store,
            "Deploy policy",
            "nothing about widgets here",
            "global",
        );
        let nearer = create(
            &mut store,
            "Widgets widgets widgets",
            "widgets widgets widgets",
            "global",
        );
        drain(&mut store, &semantic);

        let hits = store
            .search_hybrid(&params("Deploy policy", None), model::now())
            .unwrap()
            .hits;
        assert_eq!(hits[0].id, exact.id);
        assert_eq!(hits[0].match_kind, MatchKind::Title);

        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        let aliased = {
            let mut content = content("Different title", "unrelated words", "global");
            content.aliases = vec!["blue-door".to_string()];
            store
                .create_record(
                    RecordState::new_from_client(content, "dev", model::now()),
                    &Change {
                        action: Action::Add,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
                .unwrap()
        };
        create(
            &mut store,
            "Blue door policy notes",
            &"blue door ".repeat(30),
            "global",
        );
        drain(&mut store, &semantic);
        let hits = store
            .search_hybrid(&params("blue-door", None), model::now())
            .unwrap()
            .hits;
        assert_eq!(hits[0].id, aliased.id);
        assert_eq!(hits[0].match_kind, MatchKind::Alias);
        assert_ne!(nearer.id, aliased.id);
    }

    #[test]
    fn stale_records_follow_current_ones() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        let now = model::now();
        let current = create(&mut store, "Deploy notes", "deploy", "global");
        let outdated = create(
            &mut store,
            "Deploy notes old",
            "deploy deploy deploy",
            "global",
        );
        set_status(&mut store, &outdated, Status::Outdated);
        let expired = {
            let mut content = content(
                "Deploy notes expired",
                "deploy deploy deploy deploy",
                "global",
            );
            content.valid_until = Some(model::now() - jiff::SignedDuration::from_secs(60));
            store
                .create_record(
                    RecordState::new_from_client(content, "dev", now),
                    &Change {
                        action: Action::Add,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
                .unwrap()
        };
        drain(&mut store, &semantic);

        let hits = store
            .search_hybrid(&params("deploy", None), model::now())
            .unwrap()
            .hits;
        let found = ids(&hits);
        assert_eq!(found[0], current.id, "{found:?}");
        assert!(found.contains(&outdated.id), "{found:?}");
        assert!(found.contains(&expired.id), "{found:?}");
    }

    #[test]
    fn current_match_survives_more_stale_matches_than_the_cap() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        let now = model::now();
        let current = create(&mut store, "Current deploy", "deploy senin", "global");
        for index in 0..30 {
            let record = create(
                &mut store,
                &format!("Outdated deploy {index}"),
                "deploy deploy deploy deploy",
                "global",
            );
            set_status(&mut store, &record, Status::Outdated);
        }
        for index in 0..30 {
            let mut content = content(
                &format!("Expired deploy {index}"),
                "deploy deploy deploy deploy",
                "global",
            );
            content.valid_until = Some(now - jiff::SignedDuration::from_secs(60));
            store
                .create_record(
                    RecordState::new_from_client(content, "dev", now),
                    &Change {
                        action: Action::Add,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
                .unwrap();
        }
        drain(&mut store, &semantic);

        let hits = store
            .search_hybrid(&params("deploy", None), model::now())
            .unwrap()
            .hits;
        assert_eq!(hits[0].id, current.id, "{:?}", ids(&hits));
    }

    #[test]
    fn lagging_freshness_moves_to_its_group() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = semantic_for(&[&["deploy", "ship"]]);
        store.set_semantic(Arc::clone(&semantic));
        let current = create(&mut store, "Deploy notes", "deploy", "global");
        let lagging = create(&mut store, "Ship notes", "ship", "global");
        drain(&mut store, &semantic);
        set_status(&mut store, &lagging, Status::Outdated);

        let hits = store
            .search_hybrid(&params("ship", None), model::now())
            .unwrap()
            .hits;
        let found = ids(&hits);
        assert!(found.contains(&current.id), "{found:?}");
        assert!(found.contains(&lagging.id), "{found:?}");
        assert_eq!(found[0], current.id, "{found:?}");
        assert!(
            found.iter().position(|id| *id == lagging.id)
                > found.iter().position(|id| *id == current.id),
            "{found:?}"
        );
    }

    #[test]
    fn search_reads_one_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let (gated, texts, permits) = crate::embedding::GatedEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(gated));
        let old_id = {
            let mut store = Store::open(&path).unwrap();
            store.set_semantic(Arc::clone(&semantic));
            create(
                &mut store,
                "Deploy notes",
                "widgets deploy",
                "github.com/acme/widgets",
            )
        };
        let new_history = {
            let at: Timestamp = "2026-03-01T09:00:00Z".parse().unwrap();
            let state = RecordState {
                content: content("Billing notes", "invoices queue", "github.com/acme/billing")
                    .normalize()
                    .unwrap(),
                status: Status::Unverified,
                sources: vec![crate::model::Source::Owner {
                    note: None,
                    added_at: at,
                }],
                links: Vec::new(),
            };
            crate::store::portable::RecordHistory {
                id: "bbbbbbbbbb".to_string(),
                created_at: at,
                versions: vec![StoredRecord {
                    id: "bbbbbbbbbb".to_string(),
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
        };
        let search = {
            let semantic = Arc::clone(&semantic);
            let path = path.clone();
            let query = params("widgets", Some("github.com/acme/widgets"));
            std::thread::spawn(move || {
                let mut store = Store::open(&path).unwrap();
                store.set_semantic(semantic);
                store.search_hybrid(&query, model::now()).unwrap()
            })
        };

        let _ = texts
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        {
            let mut other = Store::open(&path).unwrap();
            other.import_histories([Ok(new_history)], true).unwrap();
        }
        permits.send(()).unwrap();
        let outcome = search.join().unwrap();

        assert_eq!(outcome.hits.len(), 1, "{:?}", ids(&outcome.hits));
        let hit = &outcome.hits[0];
        assert_eq!(hit.id, old_id.id);
        assert_eq!(hit.scope, "github.com/acme/widgets");
        assert!(hit.snippet.contains("widgets deploy"), "{}", hit.snippet);
        assert!(!hit.title.contains("Billing"), "{}", hit.title);
    }

    #[test]
    fn lagging_index_never_duplicates_a_record() {
        for status in [Status::Outdated, Status::Confirmed] {
            let mut store = Store::open_in_memory().unwrap();
            let semantic = test_hash();
            store.set_semantic(Arc::clone(&semantic));
            let mut record = create(&mut store, "Deploy notes", "widgets deploy", "global");
            if status == Status::Confirmed {
                set_status(&mut store, &record, Status::Outdated);
                drain(&mut store, &semantic);
                record = store.get_record(&record.id).unwrap().unwrap();
            } else {
                drain(&mut store, &semantic);
            }
            create(&mut store, "Billing notes", "invoices queue", "global");
            drain(&mut store, &semantic);
            set_status(&mut store, &record, status);
            let mut wide = params("widgets deploy", None);
            wide.limit = 10;

            let hits = store.search_hybrid(&wide, model::now()).unwrap().hits;
            let found = ids(&hits);
            let unique: HashSet<&String> = hits.iter().map(|hit| &hit.id).collect();
            assert_eq!(unique.len(), hits.len(), "{found:?}");
            assert!(!found.is_empty(), "{found:?}");
            let hit = hits.iter().find(|hit| hit.id == record.id).unwrap();
            assert_eq!(hit.match_kind, MatchKind::Keyword);
        }
    }

    #[test]
    fn expiry_boundary() {
        let now = model::now();
        for (offset, current) in [(0, true), (-1, false)] {
            let mut store = Store::open_in_memory().unwrap();
            let semantic = test_hash();
            store.set_semantic(Arc::clone(&semantic));
            let mut content = content("Deploy notes", "widgets deploy", "global");
            content.valid_until = Some(now + jiff::SignedDuration::from_secs(offset));
            let record = store
                .create_record(
                    RecordState::new_from_client(content, "dev", now),
                    &Change {
                        action: Action::Add,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
                .unwrap();
            drain(&mut store, &semantic);

            let hits = store
                .search_hybrid(&params("widgets", None), now)
                .unwrap()
                .hits;
            assert_eq!(ids(&hits), vec![record.id.clone()]);
            assert_eq!(
                freshness_of(
                    record.state.status,
                    content_valid_until(&store, &record.id),
                    now
                ),
                current
            );
        }
    }

    fn content_valid_until(store: &Store, id: &str) -> Option<Timestamp> {
        store
            .get_record(id)
            .unwrap()
            .unwrap()
            .state
            .content
            .valid_until
    }

    #[test]
    fn fusion_is_weighted_rrf() {
        assert_eq!(
            fuse(
                &["a".to_string(), "b".to_string()],
                &["b".to_string(), "c".to_string()]
            ),
            vec!["b".to_string(), "c".to_string(), "a".to_string()]
        );
        assert_eq!(
            fuse(&["a".to_string()], &["b".to_string()]),
            vec!["b".to_string(), "a".to_string()]
        );
        let vector: Vec<String> = (1..=43).map(|index| format!("v{index}")).collect();
        let fused = fuse(&["a".to_string()], &vector);
        let position = |item: &str| fused.iter().position(|value| value == item).unwrap();
        assert!(
            position("a") < position("v43"),
            "rank 43 ties and the keyword rank wins"
        );
        let vector: Vec<String> = (1..=42).map(|index| format!("v{index}")).collect();
        let fused = fuse(&["a".to_string()], &vector);
        let position = |item: &str| fused.iter().position(|value| value == item).unwrap();
        assert!(
            position("v42") < position("a"),
            "rank 42 beats a keyword rank 1"
        );
        assert_eq!(
            fuse(&["a".to_string(), "b".to_string()], &[]),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn search_hybrid_with_equals_search_hybrid() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = semantic_for(&[&["deploy", "ship"], &["monday", "senin"]]);
        store.set_semantic(Arc::clone(&semantic));
        let record = create(
            &mut store,
            "Widgets deploys run on Mondays",
            "Production deploys happen on Mondays",
            "global",
        );
        drain(&mut store, &semantic);
        let queries = [
            record.id.clone(),
            "widgets deploy".to_string(),
            "ship senin".to_string(),
            "!!!".to_string(),
            "monday".to_string(),
        ];
        for query in queries {
            let params = params(&query, None);
            let given = semantic.query(&query);
            let inside = store.search_hybrid(&params, model::now()).unwrap();
            let outside = store
                .search_hybrid_with(&params, model::now(), given)
                .unwrap();

            assert_eq!(outside.hits, inside.hits, "{query}");
            assert_eq!(outside.fallback, inside.fallback, "{query}");
        }

        semantic.set_state(crate::embedding::EngineState::Indexing);
        let params = params("monday", None);
        let given = semantic.query("monday");
        let inside = store.search_hybrid(&params, model::now()).unwrap();
        let outside = store
            .search_hybrid_with(&params, model::now(), given)
            .unwrap();
        assert_eq!(outside.hits, inside.hits);
        assert_eq!(outside.fallback, inside.fallback);
    }

    #[test]
    fn weak_vector_neighbors_are_dropped() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        create(&mut store, "Deploy notes", "widgets deploy", "global");
        drain(&mut store, &semantic);

        let outcome = store
            .search_hybrid(&params("zzqqxx", None), model::now())
            .unwrap();

        assert!(outcome.hits.is_empty(), "{:?}", ids(&outcome.hits));
        assert_eq!(outcome.fallback, None);
    }

    #[test]
    fn common_terms_leave_the_or_tier() {
        let mut store = Store::open_in_memory().unwrap();
        for index in 0..3 {
            create(&mut store, &format!("Widget {index}"), "widget", "global");
        }
        let terms = search_terms("widget unique");

        let kept = store.or_terms(&terms, 2).unwrap();

        assert!(!kept.iter().any(|term| term.contains("widget")), "{kept:?}");
        assert!(kept.iter().any(|term| term.contains("unique")), "{kept:?}");

        let both = create(&mut store, "Both notes", "widget unique", "global");
        let rare = create(&mut store, "Rare notes", "unique", "global");
        let mut semantic_store = store;
        let semantic = test_hash();
        semantic_store.set_semantic(semantic);
        let mut search = params("widget unique", None);
        search.limit = 10;
        let hits = semantic_store
            .search_hybrid_with_max(&search, model::now(), 2, None)
            .unwrap()
            .hits;
        // The AND tier keeps the common term; the OR tier runs on the rare term
        // alone, so a record with only the rare term is still a keyword hit.
        let ids: Vec<&str> = hits.iter().map(|hit| hit.id.as_str()).collect();
        assert_eq!(ids, vec![both.id.as_str(), rare.id.as_str()], "{hits:?}");
    }

    #[test]
    fn keyword_tiers_share_one_budget() {
        let mut store = Store::open_in_memory().unwrap();
        let filler = "filler ".repeat(200);
        for index in 0..10 {
            create(
                &mut store,
                &format!("Plain record {index}"),
                &format!("alpha beta {filler}"),
                "global",
            );
        }
        // Title matches outrank the long AND matches in the OR tier, so the OR
        // tier alone brings a full budget of new ids. Unrelated records keep
        // `alpha` from being a common term.
        for index in 0..60 {
            create(
                &mut store,
                &format!("Alpha note {index}"),
                "short",
                "global",
            );
        }
        for index in 0..500 {
            create(&mut store, &format!("Other {index}"), "unrelated", "global");
        }
        let terms = search_terms("alpha beta");
        let or_terms = store.or_terms(&terms, OR_TERM_MAX_DOCS).unwrap();
        let query = crate::embedding::Embedding::from_f32(&[1.0, 0.0]).unwrap();

        let rows = store
            .group_candidates(
                &params("alpha beta", None),
                &query,
                &terms,
                &or_terms,
                Freshness::Current,
                usize::MAX,
                model::now(),
                &std::collections::HashSet::new(),
                &std::collections::HashSet::new(),
                &mut std::collections::HashMap::new(),
            )
            .unwrap();

        assert_eq!(rows.current.len(), FUSED_CANDIDATES);
    }

    #[test]
    fn seen_ids_leave_the_budget_to_new_records() {
        let mut store = Store::open_in_memory().unwrap();
        // The seen records rank first, so a fixed limit would return only them.
        let seen: std::collections::HashSet<String> = (0..FUSED_CANDIDATES)
            .map(|index| {
                create(
                    &mut store,
                    &format!("Alpha alpha seen {index}"),
                    "short",
                    "global",
                )
                .id
            })
            .collect();
        let fresh: std::collections::HashSet<String> = (0..10)
            .map(|index| {
                create(
                    &mut store,
                    &format!("Alpha note {index}"),
                    "long text",
                    "global",
                )
                .id
            })
            .collect();
        for index in 0..500 {
            create(&mut store, &format!("Other {index}"), "unrelated", "global");
        }
        let terms = search_terms("alpha");
        let or_terms = store.or_terms(&terms, OR_TERM_MAX_DOCS).unwrap();
        let query = crate::embedding::Embedding::from_f32(&[1.0, 0.0]).unwrap();

        let rows = store
            .group_candidates(
                &params("alpha", None),
                &query,
                &terms,
                &or_terms,
                Freshness::Current,
                usize::MAX,
                model::now(),
                &seen,
                &std::collections::HashSet::new(),
                &mut std::collections::HashMap::new(),
            )
            .unwrap();

        let ids: std::collections::HashSet<String> =
            rows.current.into_iter().map(|row| row.id).collect();
        assert_eq!(ids, fresh);
    }

    #[test]
    fn snippets_for_keyword_and_vector_hits() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = semantic_for(&[&["deploy", "ship"]]);
        store.set_semantic(Arc::clone(&semantic));
        create(
            &mut store,
            "Deploy notes",
            "the widgets deploy every first line\nsecond line with more words",
            "global",
        );
        drain(&mut store, &semantic);

        let keyword = store
            .search_hybrid(&params("widgets", None), model::now())
            .unwrap()
            .hits;
        assert_eq!(keyword[0].match_kind, MatchKind::Keyword);
        assert!(!keyword[0].snippet.contains('\n'));
        assert!(keyword[0].snippet.chars().count() <= 160);

        let vector = store
            .search_hybrid(&params("ship", None), model::now())
            .unwrap()
            .hits;
        assert_eq!(vector[0].match_kind, MatchKind::Semantic);
        assert!(
            vector[0].snippet.starts_with("the widgets deploy"),
            "{}",
            vector[0].snippet
        );
        assert!(!vector[0].snippet.contains('\n'));
    }

    #[test]
    fn not_ready_falls_back_to_core_search() {
        let cases = [
            (
                crate::embedding::EngineState::Disabled,
                "embeddings are turned off (embedding model \"none\")",
            ),
            (
                crate::embedding::EngineState::Missing,
                "embedding model static is not installed; run ck model install on the server host",
            ),
            (
                crate::embedding::EngineState::Loading,
                "embedding model static is loading",
            ),
            (
                crate::embedding::EngineState::Indexing,
                "the embedding index is being built",
            ),
            (
                crate::embedding::EngineState::Failed("bad".to_string()),
                "embedding model failed: bad",
            ),
        ];
        for (state, reason) in cases {
            let mut store = Store::open_in_memory().unwrap();
            let semantic = Semantic::new("static", state);
            store.set_semantic(Arc::clone(&semantic));
            create(&mut store, "Deploy notes", "widgets deploy", "global");
            let query = params("widgets deploy", None);

            let expected = store.search(&query).unwrap();
            let outcome = store.search_hybrid(&query, model::now()).unwrap();

            assert_eq!(outcome.hits, expected, "{reason}");
            assert_eq!(outcome.fallback.as_deref(), Some(reason));
        }
    }

    #[test]
    fn query_without_known_words_falls_back() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = test_hash();
        store.set_semantic(Arc::clone(&semantic));
        create(&mut store, "Deploy notes", "widgets deploy", "global");
        drain(&mut store, &semantic);
        let query = params("!!!", None);

        let expected = store.search(&query).unwrap();
        let outcome = store.search_hybrid(&query, model::now()).unwrap();

        assert_eq!(outcome.hits, expected);
        assert_eq!(
            outcome.fallback.as_deref(),
            Some("the query has no words the embedding model knows")
        );
    }

    #[test]
    fn background_panic_makes_search_fall_back() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = Semantic::with_embedder(Arc::new(crate::embedding::PanickingEmbedder));
        store.set_semantic(Arc::clone(&semantic));
        let record = create(&mut store, "Deploy notes", "widgets deploy", "global");
        drain(&mut store, &semantic);
        let head = store.get_record(&record.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.content.body = "boom text".to_string();
        store
            .write_version(
                &record.id,
                head.version,
                state,
                &Change {
                    action: Action::Edit,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        assert!(matches!(
            store.embed_pending(&semantic, 256).unwrap(),
            EmbedRun::Panicked(_)
        ));
        let query = params("widgets", None);

        let expected = store.search(&query).unwrap();
        let outcome = store.search_hybrid(&query, model::now()).unwrap();

        assert_eq!(outcome.hits, expected);
        assert!(
            outcome
                .fallback
                .as_deref()
                .unwrap()
                .starts_with("embedding model failed: embedding panicked:")
        );
    }

    #[test]
    fn cross_language_query_matches() {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = semantic_for(&[&["senin", "monday"], &["rilis", "deploy", "deploys"]]);
        store.set_semantic(Arc::clone(&semantic));
        let record = create(
            &mut store,
            "Widgets deploys run on Mondays",
            "Production deploys happen on Mondays",
            "global",
        );
        drain(&mut store, &semantic);

        let hits = store
            .search_hybrid(&params("rilis hari senin", None), model::now())
            .unwrap()
            .hits;

        assert_eq!(ids(&hits), vec![record.id]);
        assert_eq!(hits[0].match_kind, MatchKind::Semantic);
    }
}
