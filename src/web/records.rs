use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::api::{RecordView, RelatedItem, SearchQuery};
use crate::ids;
use crate::model::Status;
use crate::repo;
use crate::server::{AppState, Device, routes, run_store};
use crate::store::StoredRecord;
use crate::store::corrections::CorrectionJob;
use crate::store::web::{BrowseFilter, VersionSummary};
use crate::web::auth::WebSession;
use crate::web::{Notice, WEB_DEVICE, WebError, html_response, view};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ListQuery {
    q: Option<String>,
    scope: Option<String>,
    kind: Option<String>,
    status: Option<String>,
    all_repos: Option<String>,
    history: Option<String>,
    page: Option<String>,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The list offset of a page, or None when it does not fit an SQLite offset.
fn page_offset(page: usize) -> Option<usize> {
    page.checked_sub(1)?
        .checked_mul(50)
        .filter(|offset| i64::try_from(*offset).is_ok())
}

pub async fn home() -> Response {
    Redirect::to("/records").into_response()
}

pub async fn list(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Query(query): Query<ListQuery>,
) -> Result<Response, WebError> {
    let q = non_empty(query.q);
    let scope = non_empty(query.scope);
    let kind = non_empty(query.kind);
    let status_text = non_empty(query.status);
    let page_text = non_empty(query.page);
    let all_repos = query
        .all_repos
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    let history = query
        .history
        .as_deref()
        .is_some_and(|value| !value.is_empty());

    if let Some(q) = q {
        let query = SearchQuery {
            q: q.clone(),
            repo: scope.as_deref().and_then(repo::canonical_identity),
            all_repos: all_repos || scope.is_none(),
            history,
            semantic: true,
            limit: Some(50),
        };
        let response = routes::search(
            State(state.clone()),
            Extension(Device {
                name: WEB_DEVICE.to_string(),
            }),
            Query(query),
        )
        .await
        .map_err(WebError::from)?
        .0;
        let facets = run_store(&state, |store| store.browse_facets())
            .await
            .map_err(WebError::from)?;
        let keyword_only = if response.fallback {
            let reason = response.fallback_reason.clone().unwrap_or_default();
            if state.semantic.state() == crate::embedding::EngineState::Indexing {
                let pending = run_store(&state, |store| store.embedding_pending())
                    .await
                    .map_err(WebError::from)?;
                let status = state.semantic.status(pending);

                Some(format!(
                    "Results are keyword-only: {reason} ({} indexed, {} pending).",
                    status.indexed, status.pending
                ))
            } else {
                Some(format!("Results are keyword-only: {reason}."))
            }
        } else {
            None
        };
        let list = view::ListState {
            keyword_only: keyword_only.as_deref(),
            q: Some(&q),
            scope: scope.as_deref(),
            kind: kind.as_deref(),
            status: None,
            all_repos,
            history,
            page: 1,
            has_next: false,
            facets: &facets,
            rows: &[],
            hits: Some(&response.results),
        };

        return Ok(html_response(
            StatusCode::OK,
            view::layout(
                "Records",
                &session,
                view::Section::Records,
                None,
                view::list_page(&session, &list),
            ),
        ));
    }

    let status = match status_text {
        Some(text) => Some(Status::parse(&text).ok_or_else(|| {
            WebError::new(StatusCode::BAD_REQUEST, format!("unknown status {text:?}"))
        })?),
        None => None,
    };
    let page = match page_text {
        Some(text) => text
            .parse::<usize>()
            .ok()
            .filter(|page| *page >= 1 && page_offset(*page).is_some())
            .ok_or_else(|| {
                WebError::new(StatusCode::BAD_REQUEST, "page must be a number from 1")
            })?,
        None => 1,
    };
    let filter = BrowseFilter {
        scope: scope.clone(),
        kind: kind.clone(),
        status,
    };
    let offset = page_offset(page).unwrap_or(0);
    let (mut rows, facets) = run_store(&state, move |store| {
        let rows = store.browse_records(&filter, 51, offset)?;
        let facets = store.browse_facets()?;

        Ok((rows, facets))
    })
    .await
    .map_err(WebError::from)?;
    let has_next = rows.len() > 50;
    rows.truncate(50);

    let list = view::ListState {
        keyword_only: None,
        q: None,
        scope: scope.as_deref(),
        kind: kind.as_deref(),
        status,
        all_repos,
        history,
        page,
        has_next,
        facets: &facets,
        rows: &rows,
        hits: None,
    };

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            "Records",
            &session,
            view::Section::Records,
            None,
            view::list_page(&session, &list),
        ),
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct RecordQuery {
    version: Option<i64>,
    notice: Option<String>,
}

struct RecordData {
    view: RecordView,
    head: StoredRecord,
    old: Option<StoredRecord>,
    related: Vec<RelatedItem>,
    versions: Vec<VersionSummary>,
    jobs: Vec<CorrectionJob>,
}

fn not_found(id: &str) -> WebError {
    WebError::new(StatusCode::NOT_FOUND, format!("no record {id}"))
}

pub async fn record(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Path(id): Path<String>,
    Query(query): Query<RecordQuery>,
) -> Result<Response, WebError> {
    if !ids::is_valid_id(&id) {
        return Err(not_found(&id));
    }
    let version = query.version;
    let wanted = id.clone();
    let data = run_store(&state, move |store| {
        // One snapshot, so the page never pairs lines with another version's
        // fingerprint while an import writes from another process.
        let _snapshot = store.read_snapshot()?;
        let Some(view) = store.record_view(&wanted, version)? else {
            return Ok(None);
        };
        let Some(head) = store.get_record(&wanted)? else {
            return Ok(None);
        };
        let old = match version {
            Some(version) => store.get_version(&wanted, version)?,
            None => None,
        };
        let related = store.related(&wanted)?.unwrap_or_default();
        let versions = store.version_list(&wanted)?.unwrap_or_default();
        let jobs = store.correction_jobs(&wanted, 20)?;

        Ok(Some(RecordData {
            view,
            head,
            old,
            related,
            versions,
            jobs,
        }))
    })
    .await
    .map_err(WebError::from)?;
    let Some(data) = data else {
        let message = match version {
            Some(version) => format!("record {id} has no version {version}"),
            None => format!("no record {id}"),
        };

        return Err(WebError::new(StatusCode::NOT_FOUND, message));
    };
    let notice = query.notice.as_deref().and_then(Notice::parse);
    let page = view::RecordPage {
        view: &data.view,
        head: &data.head,
        old: data.old.as_ref(),
        related: &data.related,
        versions: &data.versions,
        jobs: &data.jobs,
    };

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            &data.view.title,
            &session,
            view::Section::Records,
            notice,
            view::record_body(&session, &page),
        ),
    ))
}

#[derive(Debug, Deserialize)]
pub struct DiffQuery {
    from: i64,
    to: i64,
}

pub async fn diff(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Path(id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Result<Response, WebError> {
    if !ids::is_valid_id(&id) {
        return Err(not_found(&id));
    }
    let wanted = id.clone();
    let from = query.from;
    let to = query.to;
    let (old, new) = run_store(&state, move |store| {
        let _snapshot = store.read_snapshot()?;

        Ok((
            store.get_version(&wanted, from)?,
            store.get_version(&wanted, to)?,
        ))
    })
    .await
    .map_err(WebError::from)?;
    let (Some(old), Some(new)) = (old, new) else {
        return Err(WebError::new(
            StatusCode::NOT_FOUND,
            format!("record {id} has no version {from} or {to}"),
        ));
    };

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            "Difference",
            &session,
            view::Section::Records,
            None,
            view::diff_body(&id, &old, &new),
        ),
    ))
}

pub async fn edit_form(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Path(id): Path<String>,
) -> Result<Response, WebError> {
    if !ids::is_valid_id(&id) {
        return Err(not_found(&id));
    }
    let wanted = id.clone();
    let head = run_store(&state, move |store| {
        let _snapshot = store.read_snapshot()?;

        store.get_record(&wanted)
    })
    .await
    .map_err(WebError::from)?;
    let Some(head) = head else {
        return Err(not_found(&id));
    };
    let values = view::EditValues::of(&head);
    let title = format!("Edit {}", head.state.content.title);
    let fingerprint = crate::correct::state_fingerprint(&head.state);

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            &title,
            &session,
            view::Section::Records,
            None,
            view::edit_body(&session, &id, &values, head.version, &fingerprint, None),
        ),
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::embedding::{EngineState, Semantic, test_hash::TestHash};
    use crate::model::{Action, Change, RecordContent, RecordState};
    use crate::store::vectors::EmbedRun;

    fn session() -> Extension<WebSession> {
        Extension(WebSession {
            token_hash: String::new(),
            csrf: String::new(),
        })
    }

    fn seeded_state() -> (AppState, Arc<Semantic>) {
        let mut store = crate::store::Store::open_in_memory().unwrap();
        for index in 0..3 {
            store
                .create_record(
                    RecordState::new_from_client(
                        RecordContent {
                            kind: "fact".to_string(),
                            title: format!("Deploy note {index}"),
                            body: "deploy on monday".to_string(),
                            aliases: Vec::new(),
                            scope: "global".to_string(),
                            valid_from: None,
                            valid_until: None,
                        },
                        "seed",
                        crate::model::now(),
                    ),
                    &Change {
                        action: Action::Add,
                        device: Some("seed".to_string()),
                        restored_from: None,
                    },
                )
                .unwrap();
        }
        let semantic = Semantic::with_embedder(Arc::new(TestHash::new(&[])));
        store.set_semantic(Arc::clone(&semantic));
        (crate::server::test_state(store), semantic)
    }

    async fn page(state: &AppState, q: &str) -> String {
        let response = list(
            State(state.clone()),
            session(),
            Query(ListQuery {
                q: Some(q.to_string()),
                ..ListQuery::default()
            }),
        )
        .await
        .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();

        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn indexing_notice_shows_the_status_counts() {
        let (state, semantic) = seeded_state();
        let run = state
            .store
            .lock()
            .unwrap()
            .embed_pending(&semantic, 1)
            .unwrap();
        assert!(matches!(run, EmbedRun::Applied { read: 1, .. }));
        semantic.set_state(EngineState::Indexing);

        let body = page(&state, "deploy").await;

        assert_eq!(body.matches("class=\"notice\"").count(), 1, "{body}");
        let status = crate::server::routes::status(
            State(state),
            Extension(Device {
                name: "test".to_string(),
            }),
        )
        .await
        .unwrap()
        .0;
        let embedding = status.embedding.expect("the status has an embedding");
        assert_eq!(embedding.state, crate::api::EmbeddingState::Indexing);
        assert_eq!((embedding.indexed, embedding.pending), (1, 2));
        let expected = format!(
            "Results are keyword-only: the embedding index is being built ({} indexed, {} pending).",
            embedding.indexed, embedding.pending
        );
        assert!(body.contains(&expected), "{body}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_query_without_known_words_gets_a_notice_without_counts() {
        let (state, semantic) = seeded_state();
        semantic.set_state(EngineState::Ready);

        let body = page(&state, "!!!").await;

        assert_eq!(body.matches("class=\"notice\"").count(), 1, "{body}");
        assert!(
            body.contains(
                "Results are keyword-only: the query has no words the embedding model knows."
            ),
            "{body}"
        );
        assert!(!body.contains(" indexed, "), "{body}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_ready_model_shows_no_notice() {
        let (state, semantic) = seeded_state();
        state
            .store
            .lock()
            .unwrap()
            .embed_pending(&semantic, 10)
            .unwrap();
        semantic.set_state(EngineState::Ready);

        let body = page(&state, "deploy").await;

        assert!(!body.contains("class=\"notice\""), "{body}");
    }
}
