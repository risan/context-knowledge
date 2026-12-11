use std::cmp::Reverse;
use std::collections::HashMap;

use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use maud::Markup;
use serde::Deserialize;

use crate::embedding::EngineState;
use crate::model::Status;
use crate::repo;
use crate::server::{AppState, run_docs_read};
use crate::store::web::{DocRecord, DocsStatuses, docs_records, docs_scopes, scope_has_records};
use crate::web::auth::WebSession;
use crate::web::topics::{self, SMALL_SCOPE, TopicCache, TopicInput};
use crate::web::view::{DocsGroup, DocsIndexOwner, DocsIndexRepo};
use crate::web::{WebError, html_response, view};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DocsQuery {
    with: Option<String>,
}

fn statuses_of(query: DocsQuery) -> Result<DocsStatuses, WebError> {
    DocsStatuses::parse(query.with.as_deref().filter(|with| !with.is_empty()))
        .ok_or_else(|| WebError::new(StatusCode::BAD_REQUEST, "with must be outdated or archived"))
}

/// Splits the scopes into Global and the repositories grouped under their
/// owner, in name order. The owner is the identity minus its last segment, and
/// a leading `github.com/` is dropped from its label.
fn index_groups(scopes: Vec<(String, i64)>) -> (Option<i64>, Vec<DocsIndexOwner>) {
    let mut global = None;
    let mut owners: Vec<DocsIndexOwner> = Vec::new();
    for (scope, count) in scopes {
        if scope == "global" {
            global = Some(count);

            continue;
        }
        let (owner, name) = scope.rsplit_once('/').unwrap_or(("other", scope.as_str()));
        let label = owner.strip_prefix("github.com/").unwrap_or(owner);
        let repo = DocsIndexRepo {
            name: name.to_string(),
            scope: scope.clone(),
            count,
        };
        match owners.iter_mut().find(|group| group.label == label) {
            Some(group) => group.repos.push(repo),
            None => owners.push(DocsIndexOwner {
                label: label.to_string(),
                repos: vec![repo],
            }),
        }
    }
    owners.sort_by(|left, right| left.label.cmp(&right.label));
    for owner in &mut owners {
        owner
            .repos
            .sort_by(|left, right| left.name.cmp(&right.name));
    }

    (global, owners)
}

pub async fn index(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Query(query): Query<DocsQuery>,
) -> Result<Response, WebError> {
    let statuses = statuses_of(query)?;
    let scopes = run_docs_read(&state, move |conn| docs_scopes(conn, statuses))
        .await
        .map_err(WebError::from)?;
    let (global, owners) = index_groups(scopes);

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            "Docs",
            &session,
            view::Section::Docs,
            None,
            view::docs_index(global, &owners, statuses),
        ),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grouping {
    Topics,
    Kinds,
}

pub async fn scope_page(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Path(scope): Path<String>,
    Query(query): Query<DocsQuery>,
) -> Result<Response, WebError> {
    let statuses = statuses_of(query)?;
    let known = scope == "global" || repo::canonical_identity(&scope).as_deref() == Some(&scope);
    if !known {
        return Err(not_found(&scope));
    }

    let lookup = scope.clone();
    let records = run_docs_read(&state, move |conn| {
        if !scope_has_records(conn, &lookup)? {
            return Ok(None);
        }

        Ok(Some(docs_records(conn, &lookup, statuses)?))
    })
    .await
    .map_err(WebError::from)?
    .ok_or_else(|| not_found(&scope))?;

    let grouping = if state.semantic.state() == EngineState::Disabled {
        Grouping::Kinds
    } else {
        Grouping::Topics
    };
    let vectors = match grouping {
        Grouping::Topics => {
            let ids: Vec<String> = records.iter().map(|record| record.id.clone()).collect();

            state.semantic.vectors_for(&ids)
        }
        Grouping::Kinds => HashMap::new(),
    };
    let model = state
        .semantic
        .embedder()
        .map(|embedder| embedder.model_id().to_string())
        .unwrap_or_default();
    let cache = std::sync::Arc::clone(&state.topics);
    // Clustering and rendering every body run off the async workers, with no
    // store or engine lock held.
    let page = tokio::task::spawn_blocking(move || {
        scope_html(
            &session, &scope, statuses, records, vectors, grouping, &model, &cache,
        )
    })
    .await
    .map_err(|error| {
        WebError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("the docs task failed: {error}"),
        )
    })?;

    Ok(html_response(StatusCode::OK, page))
}

fn not_found(scope: &str) -> WebError {
    WebError::new(StatusCode::NOT_FOUND, format!("no docs for {scope}"))
}

const KIND_ORDER: [&str; 5] = ["decision", "gotcha", "procedure", "fact", "preference"];

fn kind_rank(kind: &str) -> usize {
    KIND_ORDER
        .iter()
        .position(|known| *known == kind)
        .unwrap_or(KIND_ORDER.len())
}

/// Kind first, then confirmed before the rest, then the newest.
fn display_order(records: &[DocRecord], members: &mut [usize]) {
    members.sort_by(|left, right| {
        let key = |index: usize| {
            let record = &records[index];

            (
                kind_rank(&record.kind),
                record.kind.as_str(),
                record.status != Status::Confirmed,
                Reverse(record.updated_at),
                record.id.as_str(),
            )
        };

        key(*left).cmp(&key(*right))
    });
}

/// The whole page of one scope: fingerprint, topic cache and clustering on a
/// miss, then every body rendered. Shared by the handler and the timing test.
#[allow(clippy::too_many_arguments)]
pub fn scope_html(
    session: &WebSession,
    scope: &str,
    statuses: DocsStatuses,
    records: Vec<DocRecord>,
    mut vectors: HashMap<String, Vec<f32>>,
    grouping: Grouping,
    model: &str,
    cache: &TopicCache,
) -> Markup {
    let mut groups: Vec<(String, Vec<usize>)> = match grouping {
        Grouping::Kinds => kind_groups(&records),
        Grouping::Topics => {
            let print = topics::fingerprint(
                model,
                records.iter().map(|record| {
                    (
                        record.id.as_str(),
                        record.title.as_str(),
                        record.version,
                        vectors.get(&record.id).map(Vec::as_slice),
                    )
                }),
            );
            let found = cache.get_or_compute((scope.to_string(), statuses), print, || {
                let items: Vec<TopicInput> = records
                    .iter()
                    .map(|record| TopicInput {
                        title: record.title.clone(),
                        vector: vectors.remove(&record.id),
                    })
                    .collect();

                topics::cluster(&items)
            });

            found
                .iter()
                .map(|topic| (topic.label.clone(), topic.members.clone()))
                .collect()
        }
    };
    for (_, members) in &mut groups {
        display_order(&records, members);
    }

    let docs_groups: Vec<DocsGroup<'_>> = groups
        .iter()
        .map(|(label, members)| DocsGroup {
            label,
            records: members.iter().map(|index| &records[*index]).collect(),
        })
        .collect();
    let headings = records.len() >= SMALL_SCOPE;

    view::layout(
        "Docs",
        session,
        view::Section::Docs,
        None,
        view::docs_scope_page(scope, &docs_groups, headings, statuses),
    )
}

/// One group per kind, in kind order; a small scope is one group.
fn kind_groups(records: &[DocRecord]) -> Vec<(String, Vec<usize>)> {
    let mut everything: Vec<usize> = (0..records.len()).collect();
    display_order(records, &mut everything);
    if records.len() < SMALL_SCOPE {
        return vec![(String::new(), everything)];
    }

    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for index in everything {
        let kind = &records[index].kind;
        match groups.last_mut() {
            Some((label, members)) if label == kind => members.push(index),
            _ => groups.push((kind.clone(), vec![index])),
        }
    }

    groups
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use jiff::SignedDuration;

    use super::*;
    use crate::model::{Action, Change, RecordContent, RecordState};
    use crate::server::{run_store, test_state};
    use crate::store::Store;
    use crate::store::reader::DocsReader;

    #[test]
    fn index_groups_by_owner_in_name_order() {
        let scopes = [
            ("github.com/zed/tool", 1),
            ("global", 9),
            ("gitlab.com/acme/x", 2),
            ("github.com/acme/web", 3),
            ("github.com/acme/api", 4),
        ]
        .map(|(scope, count)| (scope.to_string(), count))
        .to_vec();

        let (global, owners) = index_groups(scopes);

        assert_eq!(global, Some(9));
        let labels: Vec<&str> = owners.iter().map(|owner| owner.label.as_str()).collect();
        assert_eq!(labels, vec!["acme", "gitlab.com/acme", "zed"]);
        let names: Vec<&str> = owners[0]
            .repos
            .iter()
            .map(|repo| repo.name.as_str())
            .collect();
        assert_eq!(names, vec!["api", "web"]);
    }

    fn global_record(title: &str) -> RecordState {
        RecordState::new_from_client(
            RecordContent {
                kind: "fact".to_string(),
                title: title.to_string(),
                body: "a body".to_string(),
                aliases: Vec::new(),
                scope: "global".to_string(),
                valid_from: None,
                valid_until: None,
            },
            "dev",
            crate::model::now(),
        )
    }

    fn add_change() -> Change {
        Change {
            action: Action::Add,
            device: Some("dev".to_string()),
            restored_from: None,
        }
    }

    /// Holds the shared store lock on its own thread until released or dropped,
    /// so a failing assertion cannot leave the lock held.
    struct LockHolder {
        release: Option<mpsc::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl LockHolder {
        fn hold(state: &AppState) -> LockHolder {
            let store = Arc::clone(&state.store);
            let (held, locked) = mpsc::channel();
            let (release, released) = mpsc::channel::<()>();
            let thread = std::thread::spawn(move || {
                let _guard = store
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                held.send(()).unwrap();
                let _ = released.recv_timeout(Duration::from_secs(30));
            });
            locked.recv_timeout(Duration::from_secs(5)).unwrap();

            LockHolder {
                release: Some(release),
                thread: Some(thread),
            }
        }

        fn release(&mut self) {
            drop(self.release.take());
            if let Some(thread) = self.thread.take() {
                thread.join().unwrap();
            }
        }
    }

    impl Drop for LockHolder {
        fn drop(&mut self) {
            self.release();
        }
    }

    async fn get(address: std::net::SocketAddr, path: &str, cookie: &str) -> (u16, String, String) {
        let url = format!("http://{address}{path}");
        let cookie = format!("ck_session={cookie}");
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .build()
            .into();

        tokio::task::spawn_blocking(move || {
            let mut response = agent
                .get(&url)
                .header("Cookie", &cookie)
                .call()
                .unwrap_or_else(|error| panic!("GET {url}: {error}"));
            let status = response.status().as_u16();
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_string();
            let body = response.body_mut().read_to_string().unwrap();

            (status, location, body)
        })
        .await
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn docs_pages_answer_while_the_store_lock_is_held() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        store.set_owner_password_hash("$argon2id$first").unwrap();
        let digest = store.owner_digest().unwrap().unwrap();
        let token = "ck_docs_lock_test";
        let now = crate::model::now();
        store
            .create_web_session(
                &crate::ids::token_hash(token),
                &digest,
                now,
                now + SignedDuration::from_secs(3600),
            )
            .unwrap();
        store
            .create_record(global_record("held record"), &add_change())
            .unwrap();
        let mut state = test_state(store);
        state.docs_reader = Some(Arc::new(DocsReader::open(&path).unwrap()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = crate::server::router(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut holder = LockHolder::hold(&state);
        let (status, _, _) = get(address, "/docs", token).await;
        assert_eq!(status, 200);
        let (status, _, page) = get(address, "/docs/global", token).await;
        assert_eq!(status, 200);
        assert!(page.contains("held record"), "{page}");
        holder.release();

        run_store(&state, |store| {
            store.create_record(global_record("later record"), &add_change())
        })
        .await
        .unwrap();
        let (_, _, page) = get(address, "/docs/global", token).await;
        assert!(page.contains("later record"), "{page}");

        run_store(&state, |store| {
            store.set_owner_password_hash("$argon2id$second")
        })
        .await
        .unwrap();
        for url in ["/docs", "/docs/global"] {
            let (status, location, _) = get(address, url, token).await;
            assert_eq!(status, 303, "{url}");
            assert_eq!(location, "/login", "{url}");
        }
    }
}
