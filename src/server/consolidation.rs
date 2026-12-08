use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;

use crate::api::{RevertRequest, RevertResponse, RunList, RunReportView, StartRunResponse};
use crate::model;
use crate::server::{ApiError, AppState, Device, run_store};
use crate::store::consolidation::{StartOutcome, Trigger};

pub async fn start(
    State(state): State<AppState>,
    Extension(_device): Extension<Device>,
) -> Result<(StatusCode, Json<StartRunResponse>), ApiError> {
    let unused_days = state.schedules.unused_days;
    let now = model::now();
    let (id, outcome) = run_store(&state, move |store| {
        store.start_consolidation(Trigger::Manual, unused_days, now)
    })
    .await?;
    let run = run_store(&state, move |store| {
        store
            .consolidation_runs(50)?
            .into_iter()
            .find(|summary| summary.run == id)
            .ok_or_else(|| crate::store::StoreError::Data(format!("no summary for run {id}")))
    })
    .await?;
    let status = match outcome {
        StartOutcome::Queued => StatusCode::CREATED,
        StartOutcome::Retried | StartOutcome::Open => StatusCode::OK,
    };

    Ok((
        status,
        Json(StartRunResponse {
            run,
            outcome: outcome.as_str().to_string(),
        }),
    ))
}

pub async fn runs(State(state): State<AppState>) -> Result<Json<RunList>, ApiError> {
    let runs = run_store(&state, move |store| store.consolidation_runs(50)).await?;

    Ok(Json(RunList { runs }))
}

pub async fn report(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<RunReportView>, ApiError> {
    let report = run_store(&state, move |store| store.consolidation_report(id)).await?;
    let Some(report) = report else {
        return Err(ApiError::not_found(format!("no consolidation run {id}")));
    };

    Ok(Json(report))
}

pub async fn revert(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Path(id): Path<i64>,
    Json(request): Json<RevertRequest>,
) -> Result<Json<RevertResponse>, ApiError> {
    state
        .owner_gate
        .verify(&state, request.owner_password)
        .await?;
    let change = request.change;
    let name = device.name;
    let now = model::now();
    let outcome = run_store(&state, move |store| {
        store.revert_consolidation(id, change, &name, now)
    })
    .await?;

    Ok(Json(RevertResponse {
        reverted: outcome
            .reverted
            .into_iter()
            .map(|(seq, record, version)| crate::api::RevertEntry {
                seq,
                record,
                version,
            })
            .collect(),
        refused: outcome
            .refused
            .into_iter()
            .map(|(seq, record, reason)| crate::api::RefusedEntry {
                seq,
                record,
                reason,
            })
            .collect(),
    }))
}
