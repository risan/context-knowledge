use std::collections::HashSet;

use rusqlite::params;

use crate::api::{MatchKind, SearchHit};
use crate::ids;
use crate::model::{self, Status};
use crate::store::records::parse_optional_time;
use crate::store::{Store, StoreError};

pub struct SearchParams {
    pub query: String,
    pub repo: Option<String>,
    pub all_repos: bool,
    pub history: bool,
    pub limit: usize,
}

pub(super) const REPO_BOOST: f64 = 1.5;
const SNIPPET_CHARS: usize = 160;
pub(super) const FILTER: &str =
    "(r.scope = 'global' OR r.scope = ?2 OR ?3) AND (?4 OR r.status <> 'archived')";
pub(super) const SCOPE_RANK: &str =
    "CASE WHEN r.scope = ?2 THEN 0 WHEN r.scope = 'global' THEN 1 ELSE 2 END";

pub(super) type RowTuple = (
    String,
    i64,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

#[derive(Clone, Copy)]
pub(super) enum ExactGroup {
    Id,
    Title,
    Alias,
}

impl Store {
    pub fn search(&self, params: &SearchParams) -> Result<Vec<SearchHit>, StoreError> {
        let limit = params.limit.max(1);
        let mut hits = Vec::new();
        let mut seen = HashSet::new();
        let trimmed = params.query.trim();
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

        let terms = search_terms(trimmed);
        if hits.len() < limit && !terms.is_empty() {
            self.keyword_group(&terms.join(" "), limit, limit, params, &mut hits, &mut seen)?;
            if hits.len() < limit && terms.len() >= 2 {
                self.keyword_group(
                    &terms.join(" OR "),
                    limit.saturating_mul(2),
                    limit,
                    params,
                    &mut hits,
                    &mut seen,
                )?;
            }
        }

        hits.truncate(limit);

        Ok(hits)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn exact_group(
        &self,
        group: ExactGroup,
        match_kind: MatchKind,
        key: &str,
        params: &SearchParams,
        limit: usize,
        hits: &mut Vec<SearchHit>,
        seen: &mut HashSet<String>,
    ) -> Result<(), StoreError> {
        let (join, condition) = match group {
            ExactGroup::Id => ("", "r.id = ?1"),
            ExactGroup::Title => ("", "r.title_norm = ?1"),
            ExactGroup::Alias => (
                "JOIN record_aliases a ON a.record_id = r.id",
                "a.alias_norm = ?1",
            ),
        };
        let sql = format!(
            "SELECT r.id, r.version, r.status, r.scope, r.kind, r.title, fts.body, r.valid_from, r.valid_until
             FROM records r JOIN records_fts fts ON fts.rowid = r.seq {join}
             WHERE {condition} AND {FILTER}
             ORDER BY {SCOPE_RANK}, r.updated_at DESC LIMIT ?5"
        );

        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                key,
                params.repo,
                params.all_repos as i64,
                params.history as i64,
                limit as i64
            ],
            row_tuple,
        )?;
        for row in rows {
            let row = row?;
            if seen.insert(row.0.clone()) {
                hits.push(build_hit(row, match_kind)?);
            }
            if hits.len() >= limit {
                break;
            }
        }

        Ok(())
    }

    fn keyword_group(
        &self,
        expression: &str,
        row_limit: usize,
        result_limit: usize,
        params: &SearchParams,
        hits: &mut Vec<SearchHit>,
        seen: &mut HashSet<String>,
    ) -> Result<(), StoreError> {
        let sql = format!(
            "SELECT r.id, r.version, r.status, r.scope, r.kind, r.title,
                    snippet(records_fts, 2, '', '', '…', 16), r.valid_from, r.valid_until
             FROM records_fts JOIN records r ON r.seq = records_fts.rowid
             WHERE records_fts MATCH ?1 AND {FILTER}
             ORDER BY bm25(records_fts, 10.0, 8.0, 1.0) * (CASE WHEN r.scope = ?2 THEN ?6 ELSE 1.0 END),
                      {SCOPE_RANK}, r.updated_at DESC
             LIMIT ?5"
        );

        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                expression,
                params.repo,
                params.all_repos as i64,
                params.history as i64,
                row_limit as i64,
                REPO_BOOST
            ],
            row_tuple,
        )?;
        for row in rows {
            let row = row?;
            if seen.insert(row.0.clone()) {
                hits.push(build_hit(row, MatchKind::Keyword)?);
            }
            if hits.len() >= result_limit {
                break;
            }
        }

        Ok(())
    }
}

pub(super) fn row_tuple(row: &rusqlite::Row<'_>) -> rusqlite::Result<RowTuple> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

pub(super) fn build_hit(row: RowTuple, match_kind: MatchKind) -> Result<SearchHit, StoreError> {
    let (id, version, status, scope, kind, title, snippet, valid_from, valid_until) = row;
    let status = Status::parse(&status)
        .ok_or_else(|| StoreError::Data(format!("unknown record status {status:?}")))?;

    Ok(SearchHit {
        id,
        version,
        status,
        scope,
        kind,
        title,
        snippet: clean_snippet(&snippet),
        match_kind,
        valid_from: parse_optional_time(valid_from, "valid_from")?,
        valid_until: parse_optional_time(valid_until, "valid_until")?,
    })
}

pub(super) fn clean_snippet(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");

    collapsed.chars().take(SNIPPET_CHARS).collect()
}

pub(crate) fn search_terms(query: &str) -> Vec<String> {
    query
        .split(|character: char| !character.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .take(16)
        .map(|term| format!("\"{}\"", term.to_lowercase()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Change, RecordContent, RecordState, Status};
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

    fn create(store: &mut Store, title: &str, body: &str) -> crate::store::StoredRecord {
        store
            .create_record(
                RecordState::new_from_client(content(title, body), "dev", crate::model::now()),
                &change(Action::Add),
            )
            .unwrap()
    }

    fn create_scoped(
        store: &mut Store,
        title: &str,
        body: &str,
        scope: &str,
    ) -> crate::store::StoredRecord {
        let mut content = content(title, body);
        content.scope = scope.to_string();

        store
            .create_record(
                RecordState::new_from_client(content, "dev", crate::model::now()),
                &change(Action::Add),
            )
            .unwrap()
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

    fn archive(store: &mut Store, record: &crate::store::StoredRecord) {
        let mut state = record.state.clone();
        state.status = Status::Archived;
        store
            .write_version(&record.id, record.version, state, &change(Action::Edit))
            .unwrap();
    }

    #[test]
    fn exact_id_ranks_first() {
        let mut store = Store::open_in_memory().unwrap();
        let a = create(&mut store, "First record", "target words");
        create(
            &mut store,
            "Second record",
            &format!("see {} for details", a.id),
        );

        let hits = store.search(&params(&a.id, None)).unwrap();

        assert_eq!(hits[0].id, a.id);
        assert_eq!(hits[0].match_kind, MatchKind::Id);
    }

    #[test]
    fn exact_alias_ranks_first() {
        let mut store = Store::open_in_memory().unwrap();
        let mut content = content("House rules", "nothing here");
        content.aliases = vec!["blue-door".to_string()];
        let p = store
            .create_record(
                RecordState::new_from_client(content, "dev", crate::model::now()),
                &change(Action::Add),
            )
            .unwrap();
        create(&mut store, "Blue door policy", &"blue door ".repeat(20));

        let hits = store.search(&params("blue-door", None)).unwrap();

        assert_eq!(hits[0].id, p.id);
        assert_eq!(hits[0].match_kind, MatchKind::Alias);
    }

    #[test]
    fn exact_title_ranks_before_keyword_matches() {
        let mut store = Store::open_in_memory().unwrap();
        let exact = create(&mut store, "Deploy policy", "short");
        create(
            &mut store,
            "Notes",
            &format!("deploy policy {}", "again ".repeat(10)),
        );

        let hits = store.search(&params("deploy policy", None)).unwrap();

        assert_eq!(hits[0].id, exact.id);
        assert_eq!(hits[0].match_kind, MatchKind::Title);
    }

    #[test]
    fn equally_relevant_repo_record_ranks_first() {
        let mut store = Store::open_in_memory().unwrap();
        let repo = "github.com/acme/widgets";
        create(&mut store, "Shared text", "identical frobnicator words");
        let scoped = create_scoped(
            &mut store,
            "Shared text",
            "identical frobnicator words",
            repo,
        );

        let hits = store.search(&params("frobnicator", Some(repo))).unwrap();

        assert_eq!(hits[0].id, scoped.id);
        assert_eq!(hits[0].match_kind, MatchKind::Keyword);
    }

    #[test]
    fn repeated_git_suffix_scope_is_found_from_the_same_remote() {
        let mut store = Store::open_in_memory().unwrap();
        // The real write path canonicalizes three times (client detection, route,
        // store) and search twice (client detection, route); mirror both.
        let detected = crate::repo::normalize_remote("git@github.com:acme/x.git.git.git").unwrap();
        let routed = crate::repo::canonical_identity(&detected).unwrap();
        let record = create_scoped(&mut store, "Suffix notes", "frobnicator", &routed);

        let searched = crate::repo::canonical_identity(&detected).unwrap();
        let hits = store
            .search(&params("frobnicator", Some(&searched)))
            .unwrap();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, record.id);
        assert_eq!(hits[0].scope, searched);

        // A raw scope is canonicalized twice on a write (route, store) and once on
        // a search; both must agree, whatever the suffix case.
        let raw = "github.com/acme/Y.GIT";
        let mut content = content("Case notes", "zeppelin");
        content.scope = raw.to_string();
        let content = content.normalize().unwrap();
        let stored = store
            .create_record(
                RecordState::new_from_client(content, "dev", crate::model::now()),
                &change(Action::Add),
            )
            .unwrap();
        let searched = crate::repo::canonical_identity(raw).unwrap();
        let hits = store.search(&params("zeppelin", Some(&searched))).unwrap();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, stored.id);
    }

    #[test]
    fn other_repo_records_need_all_repos() {
        let mut store = Store::open_in_memory().unwrap();
        let current = "github.com/acme/widgets";
        let other = create_scoped(
            &mut store,
            "Foreign",
            "unique frobnicator",
            "github.com/someone/else",
        );

        let excluded = store.search(&params("frobnicator", Some(current))).unwrap();
        assert!(excluded.iter().all(|hit| hit.id != other.id));

        let mut all = params("frobnicator", Some(current));
        all.all_repos = true;
        let included = store.search(&all).unwrap();
        assert!(included.iter().any(|hit| hit.id == other.id));
    }

    #[test]
    fn records_outside_a_repo_search_global_only() {
        let mut store = Store::open_in_memory().unwrap();
        let global = create(&mut store, "Global", "frobnicator global");
        create_scoped(
            &mut store,
            "Scoped",
            "frobnicator scoped",
            "github.com/acme/widgets",
        );

        let hits = store.search(&params("frobnicator", None)).unwrap();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, global.id);
    }

    #[test]
    fn archived_needs_history() {
        let mut store = Store::open_in_memory().unwrap();
        let record = create(&mut store, "Old", "frobnicator");
        archive(&mut store, &record);

        assert!(
            store
                .search(&params("frobnicator", None))
                .unwrap()
                .is_empty()
        );

        let mut history = params("frobnicator", None);
        history.history = true;
        assert_eq!(store.search(&history).unwrap().len(), 1);
    }

    #[test]
    fn global_all_terms_match_outranks_repo_one_term_match() {
        let mut store = Store::open_in_memory().unwrap();
        let repo = "github.com/acme/widgets";
        let weak = create_scoped(&mut store, "Policy notes", "policy policy policy", repo);
        let strong = create(
            &mut store,
            "Event bus settings",
            "kafka retention policy details",
        );

        let hits = store
            .search(&params("kafka retention policy", Some(repo)))
            .unwrap();

        assert_eq!(hits[0].id, strong.id);
        assert_eq!(hits[1].id, weak.id);
        assert_eq!(hits[0].match_kind, MatchKind::Keyword);
        assert_eq!(hits[1].match_kind, MatchKind::Keyword);
    }

    #[test]
    fn repo_boost_lifts_a_slightly_weaker_repo_record() {
        let mut store = Store::open_in_memory().unwrap();
        let repo = "github.com/acme/widgets";
        for index in 0..20 {
            create(
                &mut store,
                &format!("Filler {index}"),
                "unrelated filler words",
            );
        }
        let global = create(&mut store, "Cache notes", "zeppelin words words words");
        let scoped = create_scoped(
            &mut store,
            "Cache notes",
            "zeppelin words words words words words",
            repo,
        );

        let mut unboosted = params("zeppelin", None);
        unboosted.all_repos = true;
        let hits = store.search(&unboosted).unwrap();
        assert_eq!(
            hits[0].id, global.id,
            "without the boost the global record is stronger"
        );
        assert_eq!(hits[1].id, scoped.id);

        let hits = store.search(&params("zeppelin", Some(repo))).unwrap();
        assert_eq!(hits[0].id, scoped.id);
        assert_eq!(hits[1].id, global.id);
        assert_eq!(hits[0].match_kind, MatchKind::Keyword);
    }

    #[test]
    fn strong_global_match_outranks_weak_repo_match() {
        let mut store = Store::open_in_memory().unwrap();
        let repo = "github.com/acme/widgets";
        for index in 0..20 {
            create(
                &mut store,
                &format!("Filler {index}"),
                "unrelated filler words",
            );
        }
        let weak = create_scoped(
            &mut store,
            "Long notes",
            &format!("zeppelin {}", "word ".repeat(299)),
            repo,
        );
        let strong = create(&mut store, "Zeppelin notes", "short body");

        let hits = store.search(&params("zeppelin", Some(repo))).unwrap();

        assert_eq!(hits[0].id, strong.id);
        assert_eq!(hits[1].id, weak.id);
    }

    #[test]
    fn all_terms_rank_before_any_term() {
        let mut store = Store::open_in_memory().unwrap();
        let any = create(&mut store, "Alpha notes", "alpha alpha alpha");
        let all = create(&mut store, "Mixed notes", "alpha beta");

        let hits = store.search(&params("alpha beta", None)).unwrap();

        assert_eq!(hits[0].id, all.id);
        assert_eq!(hits[1].id, any.id);
        assert_eq!(hits[0].match_kind, MatchKind::Keyword);
        assert_eq!(hits[1].match_kind, MatchKind::Keyword);
    }

    #[test]
    fn query_syntax_is_inert() {
        let mut store = Store::open_in_memory().unwrap();
        create(&mut store, "Foo bar", "foo bar baz");

        for query in ["\"foo\" AND (bar", "*", "-x:y", "NEAR("] {
            store
                .search(&params(query, None))
                .unwrap_or_else(|error| panic!("query {query:?} failed: {error}"));
        }
    }

    #[test]
    fn limit_caps_results() {
        let mut store = Store::open_in_memory().unwrap();
        for index in 0..8 {
            create(&mut store, &format!("Widget {index}"), "widget widget");
        }

        let mut params = params("widget", None);
        params.limit = 5;

        assert_eq!(store.search(&params).unwrap().len(), 5);
    }

    #[test]
    fn snippet_is_one_line() {
        let mut store = Store::open_in_memory().unwrap();
        create(
            &mut store,
            "Multiline",
            &format!("widget\nsecond line\n{}", "more ".repeat(60)),
        );

        let hits = store.search(&params("widget", None)).unwrap();

        assert!(!hits[0].snippet.contains('\n'));
        assert!(hits[0].snippet.chars().count() <= 160);
    }

    #[test]
    fn stemming_and_diacritics_match() {
        let mut store = Store::open_in_memory().unwrap();
        create(&mut store, "Deploy notes", "the service deploys often");
        create(&mut store, "Cafe notes", "café open");

        assert_eq!(store.search(&params("deploying", None)).unwrap().len(), 1);
        assert_eq!(store.search(&params("cafe", None)).unwrap().len(), 1);
    }
}
