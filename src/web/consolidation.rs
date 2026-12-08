use std::collections::BTreeMap;

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};

use crate::model;
use crate::server::{AppState, run_store};
use crate::store::consolidation::RevertOutcome;
use crate::web::auth::WebSession;
use crate::web::{WEB_DEVICE, WebError, html_response, view};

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
            Some(&session),
            None,
            view::consolidation_list(&schedules, &runs),
        ),
    ))
}

pub async fn run(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Path(run): Path<i64>,
) -> Result<Response, WebError> {
    let result = run_store(&state, move |store| {
        let Some(report) = store.consolidation_report(run)? else {
            return Ok(None);
        };
        let mut changed = BTreeMap::new();
        for change in &report.changes {
            let head = store.get_record(&change.record)?;
            let is_changed = change.reverted.is_none()
                && head.is_some_and(|head| head.version != change.to_version);
            changed.insert(change.seq, is_changed);
        }

        Ok(Some((report, changed)))
    })
    .await
    .map_err(WebError::from)?;
    let Some((report, changed)) = result else {
        return Err(WebError::new(
            StatusCode::NOT_FOUND,
            format!("no consolidation run {run}"),
        ));
    };

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            "Consolidation run",
            Some(&session),
            None,
            view::consolidation_report(&report, &changed, &session.csrf),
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
