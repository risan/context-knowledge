use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::api::SearchQuery;
use crate::model::Status;
use crate::repo;
use crate::server::{AppState, Device, routes, run_store};
use crate::store::web::BrowseFilter;
use crate::web::auth::WebSession;
use crate::web::{WEB_DEVICE, WebError, html_response, view};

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
        let list = view::ListState {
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
                Some(&session),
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
            .filter(|page| *page >= 1)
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
    let offset = (page - 1) * 50;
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
            Some(&session),
            None,
            view::list_page(&session, &list),
        ),
    ))
}
