use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};

use crate::api::{ClaimRequest, ClaimResponse, JobView, StepFailure, StepOutcome, StepResult};
use crate::config::valid_provider_name;
use crate::model;
use crate::server::{ApiError, AppState, Device, run_store};

pub async fn claim(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Json(request): Json<ClaimRequest>,
) -> Result<Json<ClaimResponse>, ApiError> {
    if request.providers.is_empty() || request.providers.len() > 16 {
        return Err(ApiError::invalid("1 to 16 providers are required"));
    }
    let mut names = HashSet::new();
    for offer in &request.providers {
        if !valid_provider_name(&offer.name) {
            return Err(ApiError::invalid(format!(
                "provider name {:?} is not valid",
                offer.name
            )));
        }
        if !(32_000..=1_000_000).contains(&offer.max_input_chars) {
            return Err(ApiError::invalid(
                "max_input_chars must be 32000 to 1000000",
            ));
        }
        if !names.insert(offer.name.clone()) {
            return Err(ApiError::invalid(format!(
                "provider {} is offered twice",
                offer.name
            )));
        }
    }

    let settings = Arc::clone(&state.jobs);
    let providers = request.providers;
    let worker = device.name;
    let step = run_store(&state, move |store| {
        store.claim_step(&worker, &providers, &settings, model::now())
    })
    .await?;

    Ok(Json(ClaimResponse { step }))
}

pub async fn submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(result): Json<StepResult>,
) -> Result<Json<StepOutcome>, ApiError> {
    let settings = Arc::clone(&state.jobs);
    let outcome = run_store(&state, move |store| {
        store.submit_step(id, &result.lease, &result.output, &settings, model::now())
    })
    .await?;

    Ok(Json(outcome))
}

pub async fn fail(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(failure): Json<StepFailure>,
) -> Result<Json<StepOutcome>, ApiError> {
    let settings = Arc::clone(&state.jobs);
    let error: String = failure.error.chars().take(2_000).collect();
    let outcome = run_store(&state, move |store| {
        store.fail_step(id, &failure.lease, &error, &settings, model::now())
    })
    .await?;

    Ok(Json(outcome))
}

pub async fn retry(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JobView>, ApiError> {
    let view = run_store(&state, move |store| store.retry_job(id, model::now())).await?;

    Ok(Json(view))
}
