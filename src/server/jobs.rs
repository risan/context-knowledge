use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};

use crate::api::{ClaimRequest, ClaimResponse, JobView, StepFailure, StepOutcome, StepResult};
use crate::config::valid_provider_name;
use crate::model;
use crate::server::{ApiError, AppState, Device, run_store};
use crate::store::{Store, StoreError};
use crate::worker::{HostError, JobHost};

pub(crate) const PREPARE_ROUNDS: usize = 8;

fn preparing(job: i64, done: usize, total: usize) -> StoreError {
    StoreError::Preparing(format!(
        "the server is still embedding the findings of job {job} ({done} of {total}); send the request again"
    ))
}

/// Runs one claim or submit. Inference for its passages happens before and between
/// store locks; the step itself runs under a strict guard with lookups only.
pub(crate) fn run_prepared<T>(
    store: &std::sync::Mutex<Store>,
    deadline: Option<std::time::Instant>,
    first: Option<i64>,
    list: impl Fn(&Store, i64) -> Result<Vec<String>, StoreError>,
    mut step: impl FnMut(&mut Store) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let semantic = store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .semantic()
        .cloned();
    let Some(semantic) = semantic else {
        let mut store = store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        return step(&mut store);
    };
    let mut keep = Vec::new();
    if let Some(job) = first {
        let texts = {
            let store = store
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            list(&store, job)?
        };
        keep.push(job);
        match semantic.prepare(job, &texts, deadline) {
            crate::embedding::Preparation::OutOfTime { done, total } => {
                return Err(preparing(job, done, total));
            }
            crate::embedding::Preparation::Done | crate::embedding::Preparation::NotReady => {}
        }
    }
    let mut last_job = first.unwrap_or(0);
    for _ in 0..PREPARE_ROUNDS {
        let mut locked = store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            return Err(preparing(last_job, 0, 0));
        }
        let outcome = {
            let guard = semantic.strict(&keep);
            let outcome = step(&mut locked);
            drop(guard);

            outcome
        };
        match outcome {
            Ok(value) => return Ok(value),
            Err(StoreError::NotPrepared {
                job: Some(job),
                text,
            }) => {
                drop(locked);
                last_job = job;
                if !keep.contains(&job) {
                    keep.push(job);
                }
                let mut texts = {
                    let store = store
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    list(&store, job)?
                };
                if !texts.contains(&text) {
                    texts.push(text);
                }
                match semantic.prepare(job, &texts, deadline) {
                    crate::embedding::Preparation::OutOfTime { done, total } => {
                        return Err(preparing(job, done, total));
                    }
                    crate::embedding::Preparation::Done
                    | crate::embedding::Preparation::NotReady => continue,
                }
            }
            Err(other) => return Err(other),
        }
    }

    Err(preparing(last_job, 0, 0))
}

/// A lease answer, a missing job or a passage miss is not the job's failure;
/// anything else escaping preparation and submit is (brief R6).
fn fails_the_job(error: &StoreError) -> bool {
    !matches!(
        error,
        StoreError::LeaseLost(_)
            | StoreError::NotFound(_)
            | StoreError::Preparing(_)
            | StoreError::NotPrepared { .. }
    )
}

/// Records a store error escaping the whole preparation-and-submit operation
/// against the job's lease. `run_prepared`'s transaction has already rolled back,
/// so the failure is written in a fresh one by `fail_step`.
pub(crate) fn fail_on_store_error(
    store: &std::sync::Mutex<Store>,
    job: i64,
    report: &StepResult,
    settings: &crate::config::JobSettings,
    result: Result<StepOutcome, StoreError>,
) -> Result<StepOutcome, StoreError> {
    let error = match result {
        Ok(outcome) => return Ok(outcome),
        Err(error) if !fails_the_job(&error) => return Err(error),
        Err(error) => error,
    };
    let failure = {
        let mut store = store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let failure = StepFailure {
            lease: report.lease.clone(),
            error: error.to_string(),
            usage: report.usage,
            kind: None,
            answered: report.answered,
        };

        store.fail_report(job, &failure, settings, model::now())
    };
    match failure {
        Ok(_) => Err(StoreError::Data(error.to_string())),
        Err(StoreError::LeaseLost(message)) => {
            eprintln!("ck serve: job {job}: the submit failed with a lost lease ({error})");

            Err(StoreError::LeaseLost(message))
        }
        Err(StoreError::NotFound(message)) => {
            eprintln!("ck serve: job {job}: the submit failed and the job is gone ({error})");

            Err(StoreError::NotFound(message))
        }
        Err(failure) => {
            eprintln!(
                "ck serve: job {job}: the submit failed ({error}) and recording the failure failed too ({failure})"
            );

            Err(StoreError::Data(error.to_string()))
        }
    }
}

pub async fn claim(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Json(request): Json<ClaimRequest>,
) -> Result<Json<ClaimResponse>, ApiError> {
    if request.providers.len() > 16 {
        return Err(ApiError::invalid("at most 16 providers are allowed"));
    }
    if request.providers.is_empty() && request.repos.is_empty() {
        return Err(ApiError::invalid("1 to 16 providers are required"));
    }
    if request.repos.len() > crate::checks::MAX_CHECK_REPOS {
        return Err(ApiError::invalid(format!(
            "at most {} repos are allowed",
            crate::checks::MAX_CHECK_REPOS
        )));
    }
    let mut repo_names = HashSet::new();
    for repo in &request.repos {
        if !crate::repo::is_repo_identity(repo) {
            return Err(ApiError::invalid(format!(
                "repo identity {repo:?} is not valid"
            )));
        }
        if !repo_names.insert(repo.clone()) {
            return Err(ApiError::invalid(format!("repo {repo} is listed twice")));
        }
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
    let repos = request.repos;
    let worker = device.name;
    // The budget counts from the request, not from when a blocking thread is free.
    let deadline = std::time::Instant::now() + state.prepare_budget;
    let prepare_state = state.clone();
    let batch = crate::store::consolidation::consolidation_batch(&settings, &providers);
    let step = tokio::task::spawn_blocking(move || {
        run_prepared(
            &prepare_state.store,
            Some(deadline),
            None,
            |store, job| store.job_passages(job, batch, model::now()),
            |store| {
                store.claim_step_with_repos(&worker, &providers, &repos, &settings, model::now())
            },
        )
    })
    .await
    .map_err(|error| {
        ApiError::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            format!("the store task failed: {error}"),
        )
    })??;

    Ok(Json(ClaimResponse { step }))
}

pub async fn submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(result): Json<StepResult>,
) -> Result<Json<StepOutcome>, ApiError> {
    let settings = Arc::clone(&state.jobs);
    let prepare_state = state.clone();
    let deadline = std::time::Instant::now() + state.prepare_budget;
    let outcome = tokio::task::spawn_blocking(move || {
        fail_on_store_error(
            &prepare_state.store,
            id,
            &result,
            &settings,
            run_prepared(
                &prepare_state.store,
                Some(deadline),
                Some(id),
                |store, job| store.submit_passages(job, &result.lease, &result.output),
                |store| store.submit_result(id, &result, &settings, model::now()),
            ),
        )
    })
    .await
    .map_err(|error| {
        ApiError::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            format!("the store task failed: {error}"),
        )
    })??;

    Ok(Json(outcome))
}

pub async fn fail(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(failure): Json<StepFailure>,
) -> Result<Json<StepOutcome>, ApiError> {
    let settings = Arc::clone(&state.jobs);
    let failure = StepFailure {
        error: failure.error.chars().take(2_000).collect(),
        ..failure
    };
    let outcome = run_store(&state, move |store| {
        store.fail_report(id, &failure, &settings, model::now())
    })
    .await?;

    Ok(Json(outcome))
}

/// Frees the steps this device left running, for a worker that was stopped
/// mid-step (a restart, a crash, a closed terminal). The lease would otherwise
/// hold the step for twice the step timeout before anything reclaims it.
pub async fn release(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let freed = run_store(&state, move |store| {
        store.release_worker_leases(&device.name, model::now())
    })
    .await?;

    Ok(Json(serde_json::json!({ "released": freed })))
}

pub async fn retry(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JobView>, ApiError> {
    let mut view = run_store(&state, move |store| store.retry_job(id, model::now())).await?;
    view.route = state
        .jobs
        .routes
        .get(crate::store::jobs::route_key(
            &view.job_type,
            &view.step,
            &state.jobs,
        ))
        .cloned();

    Ok(Json(view))
}

pub struct ServerHost {
    pub store: Arc<std::sync::Mutex<crate::store::Store>>,
    pub settings: Arc<crate::config::JobSettings>,
}

fn host_error(error: crate::store::StoreError) -> HostError {
    match error {
        crate::store::StoreError::LeaseLost(message) => HostError::LeaseLost(message),
        crate::store::StoreError::Preparing(message) => HostError::Failed(message),
        other => HostError::Failed(other.to_string()),
    }
}

impl JobHost for ServerHost {
    fn claim(&self, request: &ClaimRequest) -> Result<Option<crate::api::ClaimedStep>, HostError> {
        let batch =
            crate::store::consolidation::consolidation_batch(&self.settings, &request.providers);
        run_prepared(
            &self.store,
            None,
            None,
            |store, job| store.job_passages(job, batch, model::now()),
            |store| {
                store.claim_step(
                    crate::store::jobs::BUILTIN_WORKER,
                    &request.providers,
                    &self.settings,
                    model::now(),
                )
            },
        )
        .map_err(host_error)
    }

    fn submit(&self, job: i64, result: &StepResult) -> Result<crate::api::StepOutcome, HostError> {
        fail_on_store_error(
            &self.store,
            job,
            result,
            &self.settings,
            run_prepared(
                &self.store,
                None,
                Some(job),
                |store, job| store.submit_passages(job, &result.lease, &result.output),
                |store| store.submit_result(job, result, &self.settings, model::now()),
            ),
        )
        .map_err(host_error)
    }

    fn fail(&self, job: i64, failure: &StepFailure) -> Result<crate::api::StepOutcome, HostError> {
        let mut store = self
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        store
            .fail_report(job, failure, &self.settings, model::now())
            .map_err(host_error)
    }
}

/// Starts `slots` built-in worker threads that share the host and the stop
/// flag; claims serialize on the store lock, model calls run in parallel.
pub fn spawn_builtin_workers(
    host: Arc<ServerHost>,
    providers: Vec<crate::config::ProviderConfig>,
    poll: std::time::Duration,
    slots: usize,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> Vec<std::thread::JoinHandle<()>> {
    (0..slots.max(1))
        .map(|_| {
            let host = Arc::clone(&host);
            let providers = providers.clone();
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let options = crate::worker::WorkerOptions {
                    follow: true,
                    poll,
                    job_dir: None,
                    checks: Vec::new(),
                    stop,
                };
                let mut report = |line: String| eprintln!("ck serve: {line}");
                let _ = crate::worker::run_worker(host.as_ref(), &providers, &options, &mut report);
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use axum::Json;
    use axum::extract::{Extension, Path, State};

    use super::*;
    use crate::api::{ClaimRequest, ProviderOffer, StepResult};
    use crate::config::JobSettings;
    use crate::embedding::{GatedEmbedder, HeldEmbedder, Semantic};
    use crate::model::{Action, Change, Harness, RecordContent, RecordState, Turn};
    use crate::server::test_state;
    use crate::store::sessions::SessionMeta;
    use crate::store::{Store, StoredRecord};

    fn at(text: &str) -> jiff::Timestamp {
        text.parse().unwrap()
    }

    fn seed_session(store: &mut Store, id: &str, turns: &[&str]) {
        let meta = SessionMeta {
            harness: Harness::Claude,
            native_id: id.to_string(),
            parent: None,
            cwd: format!("/work/{id}"),
            repo: None,
            started_at: at("2026-12-01T00:00:00Z"),
        };
        let turns: Vec<Turn> = turns
            .iter()
            .map(|text| Turn {
                author: crate::model::Author::User,
                at: Some(at("2026-12-01T00:00:00Z")),
                text: text.to_string(),
            })
            .collect();
        store
            .append_turns("laptop", &meta, 0, &turns, at("2026-12-01T00:00:00Z"))
            .expect("cannot seed the session");
    }

    fn seed_record(store: &mut Store) -> StoredRecord {
        let content = RecordContent {
            kind: "fact".to_string(),
            title: "Deploy day".to_string(),
            body: "monday".to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        };
        store
            .create_record(
                RecordState::new_from_client(content, "seed", at("2026-12-01T00:00:00Z")),
                &Change {
                    action: Action::Add,
                    device: Some("seed".to_string()),
                    restored_from: None,
                },
            )
            .unwrap()
    }

    fn extract_output(count: usize) -> String {
        let findings: Vec<serde_json::Value> = (0..count)
            .map(|index| {
                serde_json::json!({
                    "kind": "fact",
                    "title": format!("Rilis senin {index}"),
                    "body": "deploy senin",
                    "aliases": [],
                    "valid_from": null,
                    "valid_until": null,
                    "links": [],
                    "quotes": [{"turn": 0, "text": "we deploy", "states_fact": true}],
                })
            })
            .collect();

        serde_json::json!({"summary": "s", "findings": findings}).to_string()
    }

    fn judge_job(store: &mut Store, findings: usize) -> i64 {
        seed_record(store);
        seed_session(store, "s1", &["we deploy on monday"]);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        store
            .job_tick(&settings, at("2026-12-02T00:00:00Z"))
            .unwrap();
        let offers = [ProviderOffer {
            name: "fake".to_string(),
            max_input_chars: 100_000,
        }];
        let step = store
            .claim_step("setup", &offers, &settings, at("2026-12-03T00:00:00Z"))
            .unwrap()
            .unwrap();
        let outcome = store
            .submit_step(
                1,
                &step.lease,
                &extract_output(findings),
                &settings,
                at("2026-12-03T00:00:00Z"),
            )
            .unwrap();
        assert_eq!(outcome.step, "judge", "{}", outcome.message);

        1
    }

    fn last_extract_lease_by(store: &mut Store, worker: &str) -> (i64, String) {
        seed_session(store, "s1", &["we deploy on monday"]);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        store
            .job_tick(&settings, at("2026-12-02T00:00:00Z"))
            .unwrap();
        let offers = [ProviderOffer {
            name: "fake".to_string(),
            max_input_chars: 100_000,
        }];
        let step = store
            .claim_step(worker, &offers, &settings, at("2026-12-03T00:00:00Z"))
            .unwrap()
            .unwrap();

        (step.job, step.lease)
    }

    fn last_extract_lease(store: &mut Store) -> (i64, String) {
        seed_session(store, "s1", &["we deploy on monday"]);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        store
            .job_tick(&settings, at("2026-12-02T00:00:00Z"))
            .unwrap();
        let offers = [ProviderOffer {
            name: "fake".to_string(),
            max_input_chars: 100_000,
        }];
        let step = store
            .claim_step("setup", &offers, &settings, at("2026-12-03T00:00:00Z"))
            .unwrap()
            .unwrap();

        (step.job, step.lease)
    }

    #[tokio::test]
    async fn release_frees_the_step_this_device_left_running() {
        // A worker stopped mid-step leaves its lease behind; the same device's
        // next worker takes that step back instead of waiting out the lease.
        let mut store = Store::open_in_memory().unwrap();
        let (job, _) = last_extract_lease_by(&mut store, "wsl");
        let state = test_state(store);

        let Json(reply) = release(
            State(state.clone()),
            Extension(Device {
                name: "wsl".to_string(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(reply["released"], 1);

        let offers = [ProviderOffer {
            name: "fake".to_string(),
            max_input_chars: 100_000,
        }];
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        let again = state
            .store
            .lock()
            .unwrap()
            .claim_step("setup", &offers, &settings, at("2026-12-03T00:10:00Z"))
            .unwrap();
        assert_eq!(again.map(|step| step.job), Some(job));
    }

    fn claim_request() -> Json<ClaimRequest> {
        Json(ClaimRequest {
            providers: vec![ProviderOffer {
                name: "fake".to_string(),
                max_input_chars: 100_000,
            }],
            repos: Vec::new(),
        })
    }

    fn state_with(
        mut store: Store,
        semantic: Arc<Semantic>,
        budget: Duration,
    ) -> crate::server::AppState {
        store.set_semantic(semantic);
        let mut state = test_state(store);
        state.prepare_budget = budget;

        state
    }

    fn create_content() -> RecordContent {
        RecordContent {
            kind: "fact".to_string(),
            title: "During the lock".to_string(),
            body: "a write".to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn job_row(path: &std::path::Path, id: i64) -> (String, Option<String>, i64, String) {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.query_row(
            "SELECT state, lease, attempts, progress FROM jobs WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
    }

    fn inject_submit_error(path: &std::path::Path, states: &str) {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute_batch(&format!(
            "CREATE TRIGGER inject_submit_error BEFORE UPDATE OF state ON jobs
             WHEN NEW.state IN ({states})
             BEGIN SELECT RAISE(ABORT, 'injected store error'); END"
        ))
        .unwrap();
    }

    fn clear_submit_error(path: &std::path::Path) {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute_batch("DROP TRIGGER IF EXISTS inject_submit_error")
            .unwrap();
    }

    fn failure_row(
        path: &std::path::Path,
        id: i64,
    ) -> (String, i64, Option<String>, Option<String>, Option<String>) {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.query_row(
            "SELECT state, failures, last_error, retry_at, lease FROM jobs WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap()
    }

    fn domain_snapshot(
        path: &std::path::Path,
        job: i64,
    ) -> (i64, i64, i64, i64, i64, i64, String, String) {
        let conn = rusqlite::Connection::open(path).unwrap();
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        };
        let extracted: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(extracted_turns), 0) FROM sessions",
                [],
                |row| row.get(0),
            )
            .unwrap();
        // Admission is queue bookkeeping that a failure ends, not domain state.
        let (step, progress) = conn
            .query_row(
                "SELECT step, json_remove(progress, '$.admitted') FROM jobs WHERE id = ?1",
                [job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();

        (
            count("records"),
            count("record_versions"),
            count("links"),
            count("session_summaries"),
            count("embed_queue"),
            extracted,
            step,
            progress,
        )
    }

    fn failure_events(path: &std::path::Path) -> i64 {
        rusqlite::Connection::open(path)
            .unwrap()
            .query_row(
                "SELECT count FROM job_failure_events WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    #[ignore = "needs CK_TEST_MODEL_DIR with the real model"]
    fn prepared_extract_submit_on_the_real_model() {
        let Ok(dir) = std::env::var("CK_TEST_MODEL_DIR") else {
            println!("CK_TEST_MODEL_DIR is not set; skipping the real-model contention test");

            return;
        };
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(&temp.path().join("ck.db")).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let model =
            crate::embedding::e5::load(std::path::Path::new(&dir), &crate::embedding::e5::E5_SMALL)
                .unwrap();
        let semantic = Semantic::with_embedder(Arc::new(model));
        store.set_semantic(Arc::clone(&semantic));
        let findings: Vec<serde_json::Value> = (0..50)
            .map(|index| {
                let body = format!(
                    "ck bench finding {index} {}",
                    "deploy monday release billing queue invoice ".repeat(50)
                );
                serde_json::json!({
                    "kind": "fact",
                    "title": format!("ck bench finding {index}"),
                    "body": body,
                    "aliases": [],
                    "valid_from": null,
                    "valid_until": null,
                    "links": [],
                    "quotes": [{"turn": 0, "text": "we deploy", "states_fact": true}],
                })
            })
            .collect();
        let output = serde_json::json!({"summary": "s", "findings": findings}).to_string();
        let texts = store.submit_passages(job, &lease, &output).unwrap();
        assert_eq!(texts.len(), 50);
        let started = Instant::now();
        let preparation = semantic.prepare(job, &texts, None);
        let preparation_time = started.elapsed();
        assert_eq!(preparation, crate::embedding::Preparation::Done);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        let started = Instant::now();
        let outcome = {
            let _guard = semantic.strict(&[job]);
            store
                .submit_step(job, &lease, &output, &settings, at("2026-12-03T00:00:00Z"))
                .unwrap()
        };
        let locked_time = started.elapsed();
        println!(
            "preparation of 50 findings: {:.0} ms; guarded submit: {:.0} ms",
            preparation_time.as_secs_f64() * 1000.0,
            locked_time.as_secs_f64() * 1000.0
        );
        assert!(matches!(
            outcome.state,
            crate::api::JobState::Done | crate::api::JobState::Pending
        ));
        assert!(
            locked_time < Duration::from_millis(250),
            "guarded submit took {locked_time:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn extract_submit_embeds_outside_the_store_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let (gated, texts, permits) = GatedEmbedder::new();
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(gated)),
            crate::server::PREPARE_BUDGET,
        );
        let handler_state = state.clone();
        let handler = tokio::spawn(async move {
            submit(
                State(handler_state),
                Path(job),
                Json(StepResult {
                    lease,
                    output: extract_output(1),
                    usage: None,
                    answered: None,
                }),
            )
            .await
        });
        let _ = texts
            .recv_timeout(Duration::from_secs(5))
            .expect("the preparation starts");

        let write_state = state.clone();
        let write = tokio::spawn(async move {
            run_store(&write_state, |store| {
                store.create_record(
                    RecordState::new_from_client(create_content(), "dev", crate::model::now()),
                    &Change {
                        action: Action::Add,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
            })
            .await
        });
        let raw = tokio::task::spawn_blocking(move || {
            let conn = crate::store::open_file(&path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE; COMMIT").unwrap();
        });
        tokio::time::timeout(Duration::from_secs(2), write)
            .await
            .expect("the store lock was held during preparation")
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), raw)
            .await
            .expect("the database was locked during preparation")
            .unwrap();

        permits.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), handler)
            .await
            .expect("the submit finished")
            .unwrap();
        assert!(
            result.is_ok(),
            "{:?}",
            result.err().map(|error| error.body.message)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn builtin_host_submit_embeds_outside_the_store_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (_job, lease) = last_extract_lease(&mut store);
        let (gated, texts, permits) = GatedEmbedder::new();
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(gated)),
            crate::server::PREPARE_BUDGET,
        );
        let host = Arc::new(ServerHost {
            store: Arc::clone(&state.store),
            settings: Arc::new(JobSettings {
                settle_minutes: 0,
                ..JobSettings::default()
            }),
        });
        let host_task = Arc::clone(&host);
        let running = tokio::task::spawn_blocking(move || {
            host_task.submit(
                1,
                &StepResult {
                    lease,
                    output: extract_output(1),
                    usage: None,
                    answered: None,
                },
            )
        });
        let _ = texts
            .recv_timeout(Duration::from_secs(5))
            .expect("the preparation starts");
        let write_state = state.clone();
        let write = tokio::spawn(async move {
            run_store(&write_state, |store| {
                store.create_record(
                    RecordState::new_from_client(create_content(), "dev", crate::model::now()),
                    &Change {
                        action: Action::Add,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
            })
            .await
        });
        tokio::time::timeout(Duration::from_secs(2), write)
            .await
            .expect("the store lock was held during preparation")
            .unwrap()
            .unwrap();
        permits.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), running)
            .await
            .expect("the submit finished")
            .unwrap();
        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn claim_prepares_only_the_selected_job() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        judge_job(&mut store, 2);
        seed_session(&mut store, "s2", &["we deploy on tuesday"]);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        store
            .job_tick(&settings, at("2026-12-02T00:00:00Z"))
            .unwrap();
        // A second job at step judge with findings of its own, never prepared.
        let (_, _, _, first_progress) = job_row(&path, 1);
        let second_progress = first_progress.replace("Rilis senin", "Second job finding");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE jobs SET step = 'judge', progress = ?1 WHERE id = 2",
                [&second_progress],
            )
            .unwrap();
        let first = store
            .job_passages(1, crate::consolidate::MIN_BATCH_ITEMS, model::now())
            .unwrap();
        let second = store
            .job_passages(2, crate::consolidate::MIN_BATCH_ITEMS, model::now())
            .unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(second.len(), 2);
        assert!(second.iter().all(|text| !first.contains(text)));
        let (gated, texts, permits) = GatedEmbedder::new();
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(gated)),
            crate::server::PREPARE_BUDGET,
        );
        let handler_state = state.clone();
        let handler = tokio::spawn(async move {
            claim(
                State(handler_state),
                Extension(Device {
                    name: "worker".to_string(),
                }),
                claim_request(),
            )
            .await
        });
        let mut received = vec![
            texts
                .recv_timeout(Duration::from_secs(5))
                .expect("the preparation starts"),
        ];

        let write_state = state.clone();
        let write = tokio::spawn(async move {
            run_store(&write_state, |store| {
                store.create_record(
                    RecordState::new_from_client(create_content(), "dev", crate::model::now()),
                    &Change {
                        action: Action::Add,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
            })
            .await
        });
        tokio::time::timeout(Duration::from_secs(2), write)
            .await
            .expect("the store lock was held during preparation")
            .unwrap()
            .unwrap();

        for _ in 0..first.len() + second.len() {
            permits.send(()).unwrap();
        }
        let reply = tokio::time::timeout(Duration::from_secs(5), handler)
            .await
            .expect("the claim answered")
            .unwrap()
            .unwrap();
        assert_eq!(reply.0.step.as_ref().map(|step| step.job), Some(1));
        while let Ok(text) = texts.try_recv() {
            received.push(text);
        }
        assert_eq!(received, first);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn claim_answers_preparing_without_a_lease() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        judge_job(&mut store, 3);
        let (gated, texts, permits) = GatedEmbedder::new();
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(gated)),
            Duration::from_millis(200),
        );
        let before = job_row(&path, 1);
        let handler_state = state.clone();
        let handler = tokio::spawn(async move {
            claim(
                State(handler_state),
                Extension(Device {
                    name: "worker".to_string(),
                }),
                claim_request(),
            )
            .await
        });
        let _ = texts
            .recv_timeout(Duration::from_secs(5))
            .expect("the preparation starts");
        std::thread::sleep(Duration::from_millis(300));
        permits.send(()).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), handler)
            .await
            .expect("the claim answered")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.body.error, "preparing");
        assert!(
            error.body.message.contains("1 of 3"),
            "{}",
            error.body.message
        );
        let after = job_row(&path, 1);
        assert_eq!(after.0, "pending");
        assert_eq!(after.1, None);
        assert_eq!(after.2, before.2);
        assert_eq!(after.3, before.3);

        let handler_state = state.clone();
        for _ in 0..3 {
            permits.send(()).unwrap();
        }
        let reply = claim(
            State(handler_state),
            Extension(Device {
                name: "worker".to_string(),
            }),
            claim_request(),
        )
        .await
        .unwrap();
        assert!(reply.0.step.is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_preparation_never_runs_the_step() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        judge_job(&mut store, 1);
        let (gated, texts, permits) = GatedEmbedder::new();
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(gated)),
            Duration::from_millis(200),
        );
        let before = job_row(&path, 1);
        let handler_state = state.clone();
        let handler = tokio::spawn(async move {
            claim(
                State(handler_state),
                Extension(Device {
                    name: "worker".to_string(),
                }),
                claim_request(),
            )
            .await
        });
        let _ = texts.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        permits.send(()).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), handler)
            .await
            .expect("the claim answered")
            .unwrap()
            .unwrap_err();

        assert_eq!(error.body.error, "preparing");
        let after = job_row(&path, 1);
        assert_eq!(after.0, "pending");
        assert_eq!(after.1, None);
        assert_eq!(after.2, before.2);
        assert_eq!(after.3, before.3);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn claim_waits_for_the_session_only_until_its_deadline() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        judge_job(&mut store, 1);
        let held = Arc::new(HeldEmbedder::new());
        let holder = {
            let held = Arc::clone(&held);
            std::thread::spawn(move || {
                let _session = held
                    .session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                std::thread::sleep(Duration::from_millis(600));
            })
        };
        let state = state_with(
            store,
            Semantic::with_embedder(held),
            Duration::from_millis(200),
        );
        let before = job_row(&path, 1);
        let started = Instant::now();
        let handler_state = state.clone();
        let error = claim(
            State(handler_state),
            Extension(Device {
                name: "worker".to_string(),
            }),
            claim_request(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.body.error, "preparing");
        assert!(started.elapsed() < Duration::from_secs(1));
        holder.join().unwrap();
        let after = job_row(&path, 1);
        assert_eq!(after.1, None);
        assert_eq!(after.2, before.2);

        let handler_state = state.clone();
        let reply = claim(
            State(handler_state),
            Extension(Device {
                name: "worker".to_string(),
            }),
            claim_request(),
        )
        .await
        .unwrap();
        assert!(reply.0.step.is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submit_answers_preparing_and_the_resend_finishes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let (gated, texts, permits) = GatedEmbedder::new();
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(gated)),
            Duration::from_millis(200),
        );
        let before = job_row(&path, job);
        let output = extract_output(1);
        let handler_state = state.clone();
        let result = StepResult {
            lease: lease.clone(),
            output: output.clone(),
            usage: None,
            answered: None,
        };
        let handler =
            tokio::spawn(
                async move { submit(State(handler_state), Path(job), Json(result)).await },
            );
        let _ = texts.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        permits.send(()).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), handler)
            .await
            .expect("the submit answered")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.body.error, "preparing");
        let after = job_row(&path, job);
        assert_eq!(after.1, before.1);
        assert_eq!(after.2, before.2);
        let (state_text, failures, last_error, retry_at, leased) = failure_row(&path, job);
        assert_eq!(state_text, "running");
        assert_eq!(failures, 0);
        assert_eq!(last_error, None);
        assert_eq!(retry_at, None);
        assert_eq!(leased, before.1);

        let handler_state = state.clone();
        let outcome = submit(
            State(handler_state),
            Path(job),
            Json(StepResult {
                lease,
                output,
                usage: None,
                answered: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(outcome.0.state, crate::api::JobState::Done);
        assert_eq!(failure_row(&path, job).1, 0);
        assert!(
            texts.recv_timeout(Duration::from_millis(100)).is_err(),
            "a prepared passage is not embedded again"
        );
    }

    fn failing_errors() -> Vec<StoreError> {
        vec![
            StoreError::VersionConflict {
                id: "abcdefghjk".to_string(),
                current_version: 2,
            },
            StoreError::Invalid("bad output".to_string()),
            StoreError::Busy("database is locked".to_string()),
        ]
    }

    #[test]
    fn submit_store_errors_fail_the_job_except_lease_lookup_and_preparation() {
        assert!(!fails_the_job(&StoreError::LeaseLost("gone".to_string())));
        assert!(!fails_the_job(&StoreError::NotFound("no job".to_string())));
        assert!(!fails_the_job(&StoreError::Preparing("wait".to_string())));
        assert!(!fails_the_job(&StoreError::NotPrepared {
            job: Some(1),
            text: "passage".to_string(),
        }));
        assert!(!fails_the_job(&StoreError::NotPrepared {
            job: None,
            text: "passage".to_string(),
        }));
        assert!(fails_the_job(&StoreError::Sqlite(
            rusqlite::Error::QueryReturnedNoRows
        )));
        assert!(fails_the_job(&StoreError::Data("bad".to_string())));
        assert!(fails_the_job(&StoreError::Busy("busy".to_string())));
        assert!(fails_the_job(&StoreError::Invalid("bad".to_string())));
        assert!(fails_the_job(&StoreError::VersionConflict {
            id: "abcdefghjk".to_string(),
            current_version: 2,
        }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn http_submit_store_error_rolls_back_and_fails_on_the_lease() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[]))),
            crate::server::PREPARE_BUDGET,
        );
        let before = domain_snapshot(&path, job);
        let before_events = failure_events(&path);
        inject_submit_error(&path, "'done'");
        let started = model::now();
        let error = submit(
            State(state.clone()),
            Path(job),
            Json(StepResult {
                lease: lease.clone(),
                output: extract_output(1),
                usage: None,
                answered: None,
            }),
        )
        .await
        .unwrap_err();
        let finished = model::now();
        assert_eq!(error.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.body.error, "store_error");
        assert!(
            error.body.message.contains("injected store error"),
            "{}",
            error.body.message
        );
        assert_eq!(
            domain_snapshot(&path, job),
            before,
            "the submit rolled back"
        );
        let (state_text, failures, last_error, retry_at, leased) = failure_row(&path, job);
        assert_eq!(state_text, "failed");
        assert_eq!(failures, 1);
        assert!(
            last_error
                .unwrap_or_default()
                .contains("injected store error"),
            "the original error is recorded"
        );
        assert_eq!(leased, None);
        let retry_at: jiff::Timestamp = retry_at.expect("a retry is planned").parse().unwrap();
        assert!(retry_at >= started + jiff::SignedDuration::from_secs(60));
        assert!(retry_at <= finished + jiff::SignedDuration::from_secs(60));
        assert_eq!(failure_events(&path), before_events + 1);

        clear_submit_error(&path);
        let requeued = state
            .store
            .lock()
            .unwrap()
            .job_tick(&settings, retry_at)
            .unwrap()
            .requeued;
        assert_eq!(requeued, 1);
        let step = state
            .store
            .lock()
            .unwrap()
            .claim_step(
                "setup",
                &[ProviderOffer {
                    name: "fake".to_string(),
                    max_input_chars: 100_000,
                }],
                &settings,
                retry_at,
            )
            .unwrap()
            .expect("the retried job is claimable");
        assert_eq!(step.job, job);
        let outcome = submit(
            State(state),
            Path(job),
            Json(StepResult {
                lease: step.lease,
                output: extract_output(1),
                usage: None,
                answered: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(outcome.0.state, crate::api::JobState::Done);
        let after = domain_snapshot(&path, job);
        assert_eq!(after.0, before.0 + 1, "one record, once");
        assert_eq!(after.3, before.3 + 1, "one session summary, once");
        assert_eq!(after.5, 1, "the session's turns are extracted once");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn builtin_submit_store_error_rolls_back_and_fails_on_the_lease() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[]))),
            crate::server::PREPARE_BUDGET,
        );
        let host = ServerHost {
            store: Arc::clone(&state.store),
            settings: Arc::new(settings.clone()),
        };
        let before = domain_snapshot(&path, job);
        let before_events = failure_events(&path);
        inject_submit_error(&path, "'done'");
        let result = host.submit(
            job,
            &StepResult {
                lease: lease.clone(),
                output: extract_output(1),
                usage: None,
                answered: None,
            },
        );
        let HostError::Failed(message) = result.unwrap_err() else {
            panic!("a store error is a failure, not a lost lease");
        };
        assert!(message.contains("injected store error"), "{message}");
        assert_eq!(
            domain_snapshot(&path, job),
            before,
            "the submit rolled back"
        );
        let (state_text, failures, last_error, retry_at, leased) = failure_row(&path, job);
        assert_eq!(state_text, "failed");
        assert_eq!(failures, 1);
        assert!(
            last_error
                .unwrap_or_default()
                .contains("injected store error")
        );
        assert_eq!(leased, None);
        let retry_at: jiff::Timestamp = retry_at.expect("a retry is planned").parse().unwrap();
        assert_eq!(failure_events(&path), before_events + 1);

        clear_submit_error(&path);
        let requeued = state
            .store
            .lock()
            .unwrap()
            .job_tick(&settings, retry_at)
            .unwrap()
            .requeued;
        assert_eq!(requeued, 1);
        let request = ClaimRequest {
            providers: vec![ProviderOffer {
                name: "fake".to_string(),
                max_input_chars: 100_000,
            }],
            repos: Vec::new(),
        };
        let step = host
            .claim(&request)
            .unwrap()
            .expect("the retry is claimable");
        assert_eq!(step.job, job);
        let outcome = host
            .submit(
                job,
                &StepResult {
                    lease: step.lease,
                    output: extract_output(1),
                    usage: None,
                    answered: None,
                },
            )
            .unwrap();
        assert_eq!(outcome.state, crate::api::JobState::Done);
        let after = domain_snapshot(&path, job);
        assert_eq!(after.0, before.0 + 1, "one record, once");
        assert_eq!(after.3, before.3 + 1, "one session summary, once");
        assert_eq!(after.5, 1, "the session's turns are extracted once");
    }

    #[test]
    fn submit_store_errors_back_off_then_wait_for_a_manual_retry() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[]))),
            crate::server::PREPARE_BUDGET,
        );
        let host = ServerHost {
            store: Arc::clone(&state.store),
            settings: Arc::new(settings.clone()),
        };
        let request = ClaimRequest {
            providers: vec![ProviderOffer {
                name: "fake".to_string(),
                max_input_chars: 100_000,
            }],
            repos: Vec::new(),
        };
        inject_submit_error(&path, "'done'");
        let waits = [60, 240, 960, 3_840, 15_360];
        let mut lease = lease;
        for (index, wait) in waits.iter().enumerate() {
            let before = model::now();
            let result = host.submit(
                job,
                &StepResult {
                    lease: lease.clone(),
                    output: extract_output(1),
                    usage: None,
                    answered: None,
                },
            );
            let after = model::now();
            assert!(
                matches!(&result, Err(HostError::Failed(message)) if message.contains("injected store error")),
                "{result:?}"
            );
            let failures = index as i64 + 1;
            let (state_text, recorded, _error, retry_at, leased) = failure_row(&path, job);
            assert_eq!(state_text, "failed");
            assert_eq!(recorded, failures);
            assert_eq!(leased, None);
            let retry_at: jiff::Timestamp = retry_at.expect("a retry is planned").parse().unwrap();
            assert!(retry_at >= before + jiff::SignedDuration::from_secs(*wait));
            assert!(retry_at <= after + jiff::SignedDuration::from_secs(*wait));
            let requeued = state
                .store
                .lock()
                .unwrap()
                .job_tick(&settings, retry_at)
                .unwrap()
                .requeued;
            assert_eq!(requeued, 1);
            if index + 1 < waits.len() {
                lease = host.claim(&request).unwrap().expect("the next try").lease;
            }
        }

        let claimed = host.claim(&request).unwrap().expect("the sixth try");
        let result = host.submit(
            job,
            &StepResult {
                lease: claimed.lease,
                output: extract_output(1),
                usage: None,
                answered: None,
            },
        );
        assert!(matches!(result, Err(HostError::Failed(_))));
        let (state_text, failures, error, retry_at, leased) = failure_row(&path, job);
        assert_eq!(state_text, "failed");
        assert_eq!(failures, 6);
        assert!(retry_at.is_none(), "the sixth failure stops the retries");
        assert_eq!(leased, None);
        assert!(error.unwrap_or_default().contains("injected store error"));
        let later = model::now() + jiff::SignedDuration::from_secs(365 * 24 * 60 * 60);
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .job_tick(&settings, later)
                .unwrap()
                .requeued,
            0
        );
        let status = state
            .store
            .lock()
            .unwrap()
            .jobs_status(&settings, later)
            .unwrap();
        let text = crate::cli::output::jobs_text(&status);
        assert!(
            text.contains(&format!(
                ": injected store error (attempts 6; ck jobs retry {job})"
            )),
            "{text}"
        );

        state.store.lock().unwrap().retry_job(job, later).unwrap();
        clear_submit_error(&path);
        let claimed = host.claim(&request).unwrap().expect("the manual retry");
        let outcome = host
            .submit(
                job,
                &StepResult {
                    lease: claimed.lease,
                    output: extract_output(1),
                    usage: None,
                    answered: None,
                },
            )
            .unwrap();
        assert_eq!(outcome.state, crate::api::JobState::Done);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failing_submit_errors_answer_500_store_error() {
        for error in failing_errors() {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("ck.db");
            let mut store = Store::open(&path).unwrap();
            let (job, lease) = last_extract_lease(&mut store);
            let settings = JobSettings {
                settle_minutes: 0,
                ..JobSettings::default()
            };
            let state = state_with(
                store,
                Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[]))),
                crate::server::PREPARE_BUDGET,
            );
            let expected = error.to_string();
            let report = StepResult {
                lease,
                output: String::new(),
                usage: None,
                answered: None,
            };
            let result = fail_on_store_error(&state.store, job, &report, &settings, Err(error));
            let recorded = match result {
                Err(StoreError::Data(message)) => message,
                other => panic!("expected the failure answer, got {other:?}"),
            };
            assert_eq!(recorded, expected);
            let api_error = crate::server::ApiError::from(StoreError::Data(recorded));
            assert_eq!(
                api_error.status,
                axum::http::StatusCode::INTERNAL_SERVER_ERROR
            );
            assert_eq!(api_error.body.error, "store_error");
            let (state_text, failures, _error, _retry_at, _lease) = failure_row(&path, job);
            assert_eq!(state_text, "failed");
            assert_eq!(failures, 1);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_lost_lease_or_missing_job_records_no_failure() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, _lease) = last_extract_lease(&mut store);
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[]))),
            crate::server::PREPARE_BUDGET,
        );
        inject_submit_error(&path, "'done'");
        let before_events = failure_events(&path);
        let error = submit(
            State(state.clone()),
            Path(job),
            Json(StepResult {
                lease: "wrong lease".to_string(),
                output: extract_output(1),
                usage: None,
                answered: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(error.body.error, "lease_lost");
        let error = submit(
            State(state),
            Path(999),
            Json(StepResult {
                lease: "wrong lease".to_string(),
                output: extract_output(1),
                usage: None,
                answered: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::NOT_FOUND);
        assert_eq!(error.body.error, "not_found");
        let (state_text, failures, last_error, retry_at, leased) = failure_row(&path, job);
        assert_eq!(state_text, "running");
        assert_eq!(failures, 0);
        assert_eq!(last_error, None);
        assert_eq!(retry_at, None);
        assert!(leased.is_some());
        assert_eq!(failure_events(&path), before_events);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_failure_write_leaves_the_job_running() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[]))),
            crate::server::PREPARE_BUDGET,
        );
        let before = domain_snapshot(&path, job);
        inject_submit_error(&path, "'done', 'failed'");
        let error = submit(
            State(state),
            Path(job),
            Json(StepResult {
                lease: lease.clone(),
                output: extract_output(1),
                usage: None,
                answered: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(error.body.message.contains("injected store error"));
        let (state_text, failures, _error, retry_at, leased) = failure_row(&path, job);
        assert_eq!(state_text, "running");
        assert_eq!(failures, 0);
        assert_eq!(retry_at, None);
        assert_eq!(leased, Some(lease));
        assert_eq!(domain_snapshot(&path, job), before);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forced_passage_miss_in_submit_is_recovered_without_a_failure() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let settings = JobSettings {
            settle_minutes: 0,
            ..JobSettings::default()
        };
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[]))),
            crate::server::PREPARE_BUDGET,
        );
        let output = extract_output(1);
        let report = StepResult {
            lease: lease.clone(),
            output: output.clone(),
            usage: None,
            answered: None,
        };
        let result = fail_on_store_error(
            &state.store,
            job,
            &report,
            &settings,
            run_prepared(
                &state.store,
                None,
                Some(job),
                |_, _| Ok(Vec::new()),
                |store| store.submit_step(job, &lease, &output, &settings, model::now()),
            ),
        );
        let outcome = result.unwrap();
        assert_eq!(outcome.state, crate::api::JobState::Done);
        let (state_text, failures, last_error, _retry_at, _leased) = failure_row(&path, job);
        assert_eq!(state_text, "done");
        assert_eq!(failures, 0);
        assert_eq!(last_error, None);
    }

    fn usage_of(tokens: u64) -> Option<crate::api::TokenUsage> {
        Some(crate::api::TokenUsage {
            input_tokens: tokens,
            cached_input_tokens: 0,
            output_tokens: 0,
        })
    }

    /// Input tokens counted for a job: its done stats, else its progress.
    fn input_tokens(path: &std::path::Path, job: i64) -> i64 {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.query_row(
            "SELECT COALESCE(json_extract(stats, '$.input_tokens'),
                             json_extract(progress, '$.usage.input_tokens'), 0)
             FROM jobs WHERE id = ?1",
            [job],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preparing_resend_counts_usage_once() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let (gated, texts, permits) = GatedEmbedder::new();
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(gated)),
            Duration::from_millis(200),
        );
        let result = StepResult {
            lease: lease.clone(),
            output: extract_output(1),
            usage: usage_of(1000),
            answered: Some(true),
        };
        let handler_state = state.clone();
        let first = result.clone();
        let handler =
            tokio::spawn(async move { submit(State(handler_state), Path(job), Json(first)).await });
        let _ = texts.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        permits.send(()).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), handler)
            .await
            .expect("the submit answered")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.body.error, "preparing");
        assert_eq!(input_tokens(&path, job), 0);

        let outcome = submit(State(state), Path(job), Json(result)).await.unwrap();

        assert_eq!(outcome.0.state, crate::api::JobState::Done);
        assert_eq!(input_tokens(&path, job), 1000);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn store_error_submit_counts_usage_on_the_failure() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let (job, lease) = last_extract_lease(&mut store);
        let state = state_with(
            store,
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[]))),
            crate::server::PREPARE_BUDGET,
        );
        inject_submit_error(&path, "'done'");

        let error = submit(
            State(state),
            Path(job),
            Json(StepResult {
                lease,
                output: extract_output(1),
                usage: usage_of(1000),
                answered: Some(true),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.body.error, "store_error");
        assert_eq!(failure_row(&path, job).0, "failed");
        assert_eq!(input_tokens(&path, job), 1000);
    }

    fn pending_store(path: &std::path::Path, sessions: usize) -> Store {
        let mut store = Store::open(path).unwrap();
        for index in 0..sessions {
            seed_session(&mut store, &format!("s{index}"), &["we deploy on monday"]);
        }
        store
            .job_tick(
                &JobSettings {
                    settle_minutes: 0,
                    ..JobSettings::default()
                },
                at("2026-12-02T00:00:00Z"),
            )
            .unwrap();

        store
    }

    #[test]
    fn concurrent_slots_never_share_a_job() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let host = Arc::new(ServerHost {
            store: Arc::new(std::sync::Mutex::new(pending_store(&path, 6))),
            settings: Arc::new(JobSettings {
                settle_minutes: 0,
                ..JobSettings::default()
            }),
        });
        let request = claim_request().0;

        let threads: Vec<_> = (0..4)
            .map(|_| {
                let host = Arc::clone(&host);
                let request = request.clone();
                std::thread::spawn(move || host.claim(&request).unwrap().unwrap())
            })
            .collect();
        let steps: Vec<crate::api::ClaimedStep> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();

        let jobs: std::collections::BTreeSet<i64> = steps.iter().map(|step| step.job).collect();
        assert_eq!(jobs.len(), 4);
        for step in &steps {
            let (state, lease, attempts, _) = job_row(&path, step.job);
            assert_eq!(state, "running");
            assert_eq!(lease.as_deref(), Some(step.lease.as_str()));
            assert_eq!(attempts, 1);
        }
    }

    #[test]
    fn builtin_slots_stop_on_the_stop_flag() {
        let host = Arc::new(ServerHost {
            store: Arc::new(std::sync::Mutex::new(Store::open_in_memory().unwrap())),
            settings: Arc::new(JobSettings::default()),
        });
        let provider = crate::config::ProviderConfig {
            name: "fake".to_string(),
            kind: crate::config::ProviderKind::Deepseek,
            model: "deepseek-flash".to_string(),
            base_url: Some("http://127.0.0.1:9".to_string()),
            api_key: Some("sk-test-0123456789abcdefghij".to_string()),
            json_mode: true,
            max_output_tokens: None,
            max_input_chars: 150_000,
            command: None,
            effort: None,
            home: None,
            extra_body: None,
        };
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handles = spawn_builtin_workers(
            host,
            vec![provider],
            Duration::from_millis(50),
            3,
            Arc::clone(&stop),
        );
        assert_eq!(handles.len(), 3);
        std::thread::sleep(Duration::from_millis(100));

        stop.store(true, std::sync::atomic::Ordering::SeqCst);

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !handles.iter().all(|handle| handle.is_finished()) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(handles.iter().all(|handle| handle.is_finished()));
    }
}
