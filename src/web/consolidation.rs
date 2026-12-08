use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::model;
use crate::server::{AppState, run_store};
use crate::store::consolidation::RevertOutcome;
use crate::web::auth::WebSession;
use crate::web::{Notice, WEB_DEVICE, WebError, html_response, view};

pub async fn runs(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
) -> Result<Response, WebError> {
    let settings = state.schedules.clone();
    let (schedules, runs) = run_store(&state, move |store| {
        let schedules = store.schedule_status(&settings, model::now())?;
        let runs = store.consolidation_runs(50)?;

        Ok((schedules, runs))
    })
    .await
    .map_err(WebError::from)?;

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            "Consolidation",
            &session,
            view::Section::Consolidation,
            None,
            view::consolidation_list(&schedules, &runs),
        ),
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct RunQuery {
    notice: Option<String>,
}

pub async fn run(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Path(run): Path<i64>,
    Query(query): Query<RunQuery>,
) -> Result<Response, WebError> {
    let result = run_store(&state, move |store| {
        let Some(report) = store.consolidation_report(run)? else {
            return Ok(None);
        };
        // The store's own revert guards decide which forms the page offers, so
        // a change revertible after its later check was reverted keeps its form.
        let blocked = store.consolidation_revert_blocks(run)?;

        Ok(Some((report, blocked)))
    })
    .await
    .map_err(WebError::from)?;
    let Some((report, blocked)) = result else {
        return Err(WebError::new(
            StatusCode::NOT_FOUND,
            format!("no consolidation run {run}"),
        ));
    };

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            "Consolidation run",
            &session,
            view::Section::Consolidation,
            query.notice.as_deref().and_then(Notice::parse),
            view::consolidation_report(&report, &blocked, &session.csrf),
        ),
    ))
}

fn redirect(run: i64, outcome: &RevertOutcome) -> Response {
    let notice = if outcome.refused.is_empty() {
        "reverted"
    } else {
        "revert_refused"
    };

    Redirect::to(&format!("/consolidation/{run}?notice={notice}")).into_response()
}

pub async fn revert_run(
    State(state): State<AppState>,
    Extension(_session): Extension<WebSession>,
    Extension(_form): Extension<crate::web::FormPairs>,
    Path(run): Path<i64>,
) -> Result<Response, WebError> {
    let outcome = run_store(&state, move |store| {
        store.revert_consolidation(run, None, WEB_DEVICE, model::now())
    })
    .await
    .map_err(WebError::from)?;

    Ok(redirect(run, &outcome))
}

pub async fn revert_change(
    State(state): State<AppState>,
    Extension(_session): Extension<WebSession>,
    Extension(_form): Extension<crate::web::FormPairs>,
    Path((run, seq)): Path<(i64, i64)>,
) -> Result<Response, WebError> {
    let outcome = run_store(&state, move |store| {
        store.revert_consolidation(run, Some(seq), WEB_DEVICE, model::now())
    })
    .await
    .map_err(WebError::from)?;

    Ok(redirect(run, &outcome))
}
