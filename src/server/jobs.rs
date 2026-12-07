use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};

use crate::api::{
    ClaimRequest, ClaimResponse, JobView, ProviderOffer, StepFailure, StepOutcome, StepResult,
};
use crate::config::valid_provider_name;
use crate::model;
use crate::server::{ApiError, AppState, Device, run_store};
use crate::worker::{HostError, JobHost};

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
    let mut view = run_store(&state, move |store| store.retry_job(id, model::now())).await?;
    view.route = state.jobs.routes.get(&view.job_type).cloned();

    Ok(Json(view))
}

pub struct ServerHost {
    pub store: Arc<std::sync::Mutex<crate::store::Store>>,
    pub settings: Arc<crate::config::JobSettings>,
}

fn host_error(error: crate::store::StoreError) -> HostError {
    match error {
        crate::store::StoreError::LeaseLost(message) => HostError::LeaseLost(message),
        other => HostError::Failed(other.to_string()),
    }
}

impl JobHost for ServerHost {
    fn claim(
        &self,
        offers: &[ProviderOffer],
    ) -> Result<Option<crate::api::ClaimedStep>, HostError> {
        let mut store = self
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        store
            .claim_step(
                crate::store::jobs::BUILTIN_WORKER,
                offers,
                &self.settings,
                model::now(),
            )
            .map_err(host_error)
    }

    fn submit(&self, job: i64, result: &StepResult) -> Result<crate::api::StepOutcome, HostError> {
        let mut store = self
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        store
            .submit_step(
                job,
                &result.lease,
                &result.output,
                &self.settings,
                model::now(),
            )
            .map_err(host_error)
    }

    fn fail(&self, job: i64, failure: &StepFailure) -> Result<crate::api::StepOutcome, HostError> {
        let mut store = self
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        store
            .fail_step(
                job,
                &failure.lease,
                &failure.error,
                &self.settings,
                model::now(),
            )
            .map_err(host_error)
    }
}

pub fn spawn_builtin_worker(
    host: Arc<ServerHost>,
    providers: Vec<crate::config::ProviderConfig>,
    poll: std::time::Duration,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let options = crate::worker::WorkerOptions {
            follow: true,
            poll,
            job_dir: None,
            stop,
        };
        let mut report = |line: String| eprintln!("ck serve: {line}");
        let _ = crate::worker::run_worker(host.as_ref(), &providers, &options, &mut report);
    })
}
