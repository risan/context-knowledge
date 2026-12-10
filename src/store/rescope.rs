//! Bulk re-filing of `global` records that name their repository.
//!
//! A finding is filed `global` when the model chose it (knowledge that is not
//! specific to one repository) and also when the repository it is about was
//! not offered at extraction: a session that started outside any checkout, or
//! one whose touched repositories arrived later. Only the second kind is
//! misfiled, and the record itself is the evidence: its title or an alias names
//! one repository its sessions touched, and its body names no other one. A
//! record that names several repositories is cross-repository knowledge and
//! stays `global`, where every repository's search finds it.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params;

use crate::model::{Action, Change, Source};
use crate::store::records::{load_record, write_version_tx};
use crate::store::{Store, StoreError};

/// The device a re-filing version is recorded under.
pub const RESCOPE_DEVICE: &str = "@rescope";

/// A repository short name shorter than this is too generic to count as a
/// mention (`api`, `web`).
const MIN_NAME_CHARS: usize = 4;

/// A `global` record and the one repository it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rescope {
    pub id: String,
    pub version: i64,
    pub title: String,
    pub target: String,
}

/// A `global` record's current content and the session sources it came from.
struct GlobalRecord {
    id: String,
    version: i64,
    title: String,
    body: String,
    aliases: Vec<String>,
    sessions: Vec<(String, String)>,
}

impl Store {
    /// The `global` records that name exactly one repository their sessions
    /// touched, in title or alias, and no other one in the body.
    pub fn rescope_candidates(&self) -> Result<Vec<Rescope>, StoreError> {
        let repos = self.session_repositories()?;
        let mut found = Vec::new();
        for record in self.global_records()? {
            let touched: BTreeSet<&str> = record
                .sessions
                .iter()
                .filter_map(|key| repos.get(key))
                .flatten()
                .map(String::as_str)
                .collect();
            if let Some(target) = named_repository(&record, &touched) {
                found.push(Rescope {
                    id: record.id,
                    version: record.version,
                    title: record.title,
                    target: target.to_string(),
                });
            }
        }

        Ok(found)
    }

    /// Files every candidate under its repository, all in one transaction, each
    /// as a new version with status, sources and links kept. A record that
    /// changed since `candidates` were read is skipped, not overwritten.
    pub fn apply_rescopes(&mut self, candidates: &[Rescope]) -> Result<usize, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let change = Change {
            action: Action::Edit,
            device: Some(RESCOPE_DEVICE.to_string()),
            restored_from: None,
        };
        let now = crate::model::now();
        let mut moved = 0;
        for candidate in candidates {
            let Some(record) = load_record(&transaction, &candidate.id, None)? else {
                continue;
            };
            if record.version != candidate.version || record.state.content.scope != "global" {
                continue;
            }
            let mut state = record.state;
            state.content.scope.clone_from(&candidate.target);
            if write_version_tx(
                &transaction,
                &candidate.id,
                record.version,
                state,
                &change,
                now,
            )? {
                moved += 1;
            }
        }
        transaction.commit()?;

        Ok(moved)
    }

    fn global_records(&self) -> Result<Vec<GlobalRecord>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT r.id, r.version, r.title, v.body, v.aliases, v.sources
             FROM records r JOIN record_versions v
               ON v.record_id = r.id AND v.version = r.version
             WHERE r.scope = 'global' AND r.status <> 'archived'
             ORDER BY r.id",
        )?;
        let rows = statement.query_map(params![], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        let mut records = Vec::new();
        for row in rows {
            let (id, version, title, body, aliases, sources) = row?;
            let aliases: Vec<String> = serde_json::from_str(&aliases).map_err(|error| {
                StoreError::Data(format!("record {id} has invalid aliases: {error}"))
            })?;
            let sources: Vec<Source> = serde_json::from_str(&sources).map_err(|error| {
                StoreError::Data(format!("record {id} has invalid sources: {error}"))
            })?;
            let sessions = sources
                .into_iter()
                .filter_map(|source| match source {
                    Source::Session {
                        harness, session, ..
                    } => Some((harness, session)),
                    _ => None,
                })
                .collect();
            records.push(GlobalRecord {
                id,
                version,
                title,
                body,
                aliases,
                sessions,
            });
        }

        Ok(records)
    }

    /// Every repository each session sat in or touched, by harness and id.
    fn session_repositories(
        &self,
    ) -> Result<BTreeMap<(String, String), BTreeSet<String>>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT s.harness, s.native_id, s.repo FROM sessions s WHERE s.repo IS NOT NULL
             UNION
             SELECT s.harness, s.native_id, r.repo
             FROM sessions s JOIN session_repos r ON r.session_seq = s.seq",
        )?;
        let rows = statement.query_map(params![], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut repos: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for row in rows {
            let (harness, session, repo) = row?;
            repos.entry((harness, session)).or_default().insert(repo);
        }

        Ok(repos)
    }
}

/// The one repository the record's title or aliases name, when its body names
/// none of the other touched ones.
fn named_repository<'a>(record: &GlobalRecord, touched: &BTreeSet<&'a str>) -> Option<&'a str> {
    let mut named = touched.iter().filter(|repo| {
        mentions(&record.title, repo) || record.aliases.iter().any(|alias| mentions(alias, repo))
    });
    let target = *named.next()?;
    if named.next().is_some() {
        return None;
    }
    let other_in_body = touched
        .iter()
        .any(|repo| *repo != target && mentions(&record.body, repo));

    (!other_in_body).then_some(target)
}

/// Whether `text` names the repository `identity` (`github.com/acme/widgets`):
/// the identity itself, or its last segment as a whole name. A segment inside a
/// path or a longer name (`widgets-api`), or used as a SQL schema qualifier
/// (`widgets.sp_x`), is not a mention. Case matters: a repository's name is
/// lowercase, and the same word in capitals (`MEUS`) names a product.
fn mentions(text: &str, identity: &str) -> bool {
    if text.contains(identity) {
        return true;
    }
    let Some(short) = identity.rsplit('/').next() else {
        return false;
    };
    if short.chars().count() < MIN_NAME_CHARS {
        return false;
    }
    let part_of_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    text.match_indices(short).any(|(start, _)| {
        let before = text[..start].chars().next_back();
        let rest = &text[start + short.len()..];
        let mut after = rest.chars();
        let next = after.next();
        let free_before = before.is_none_or(|c| !(part_of_name(c) || c == '.' || c == '/'));
        let free_after = match next {
            None => true,
            Some('.') => !after.next().is_some_and(part_of_name),
            Some(c) => !part_of_name(c),
        };

        free_before && free_after
    })
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::*;
    use crate::model::{Author, Harness, RecordContent, RecordState, Status, Turn};
    use crate::store::sessions::SessionMeta;

    const API: &str = "github.com/acme/widgets-api";
    const WEB: &str = "github.com/acme/widgets";

    fn ts(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    /// A session started outside any checkout that touched `touched`.
    fn session(store: &mut Store, id: &str, touched: &[&str]) {
        let meta = SessionMeta {
            harness: Harness::Claude,
            native_id: id.to_string(),
            parent: None,
            cwd: "/home/me/code".to_string(),
            repo: None,
            started_at: ts("2026-12-01T10:00:00Z"),
        };
        let turn = Turn {
            author: Author::User,
            at: Some(ts("2026-12-01T10:00:01Z")),
            text: "hello".to_string(),
        };
        let touched: Vec<String> = touched.iter().map(|repo| repo.to_string()).collect();
        store
            .append_upload(
                "dev",
                &meta,
                0,
                &[turn],
                &touched,
                ts("2026-12-01T10:00:02Z"),
            )
            .unwrap();
    }

    fn record(store: &mut Store, title: &str, body: &str, sessions: &[&str]) -> String {
        let content = RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        };
        let mut state = RecordState::new_from_client(content, "dev", ts("2026-12-01T11:00:00Z"));
        for session in sessions {
            state.sources.push(Source::Session {
                harness: "claude".to_string(),
                session: (*session).to_string(),
                quotes: Vec::new(),
                added_at: ts("2026-12-01T11:00:00Z"),
            });
        }
        let change = Change {
            action: Action::Add,
            device: Some("dev".to_string()),
            restored_from: None,
        };

        store.create_record(state, &change).unwrap().id
    }

    #[test]
    fn only_a_record_that_names_one_touched_repository_moves() {
        let mut store = Store::open_in_memory().unwrap();
        session(&mut store, "s1", &[API, WEB]);
        session(&mut store, "s2", &[WEB]);
        let named = record(
            &mut store,
            "widgets-api retries twice",
            "Then it gives up.",
            &["s1"],
        );
        // Kept global: knowledge with no repository in its name.
        record(
            &mut store,
            "Deploys run on Mondays",
            "Across every service.",
            &["s1"],
        );
        // Kept global: names two of its repositories.
        record(
            &mut store,
            "widgets-api and widgets share a key",
            "",
            &["s1"],
        );
        // Kept global: the body names the other repository too.
        record(
            &mut store,
            "widgets-api reads a flag",
            "widgets sets it.",
            &["s1"],
        );
        // Kept global: a repository its sessions never touched.
        record(&mut store, "widgets-api is slow", "", &["s2"]);
        // A capitalised product name or a schema qualifier is not the repository.
        record(&mut store, "WIDGETS pricing", "", &["s2"]);
        record(&mut store, "widgets.sp_upsert locks", "", &["s2"]);

        let found = store.rescope_candidates().unwrap();

        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0].id.as_str(), found[0].target.as_str()),
            (named.as_str(), API)
        );
    }

    #[test]
    fn applying_keeps_trust_and_sources_and_skips_a_changed_record() {
        let mut store = Store::open_in_memory().unwrap();
        session(&mut store, "s1", &[API]);
        let moved = record(&mut store, "widgets-api retries twice", "", &["s1"]);
        let raced = record(&mut store, "widgets-api reads a flag", "", &["s1"]);
        let mut confirmed = store.get_record(&moved).unwrap().unwrap().state;
        confirmed.status = Status::Confirmed;
        let edit = Change {
            action: Action::Edit,
            device: Some("dev".to_string()),
            restored_from: None,
        };
        store.write_version(&moved, 1, confirmed, &edit).unwrap();
        let found = store.rescope_candidates().unwrap();
        // The other record changes between the dry run and the apply.
        let mut edited = store.get_record(&raced).unwrap().unwrap().state;
        edited.content.body = "edited".to_string();
        store.write_version(&raced, 1, edited, &edit).unwrap();
        let before = store.get_record(&moved).unwrap().unwrap();

        assert_eq!(store.apply_rescopes(&found).unwrap(), 1);

        let after = store.get_record(&moved).unwrap().unwrap();
        assert_eq!(after.state.content.scope, API);
        assert_eq!(after.version, before.version + 1);
        assert_eq!(after.state.status, Status::Confirmed);
        assert_eq!(after.state.sources, before.state.sources);
        assert_eq!(after.change.device.as_deref(), Some(RESCOPE_DEVICE));
        assert_eq!(
            store
                .get_record(&raced)
                .unwrap()
                .unwrap()
                .state
                .content
                .scope,
            "global"
        );
        assert!(
            store
                .rescope_candidates()
                .unwrap()
                .iter()
                .all(|c| c.id != moved)
        );
    }
}
