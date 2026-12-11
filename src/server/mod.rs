pub mod consolidation;
pub mod flag;
pub mod jobs;
pub mod memory;
pub mod owner;
pub mod routes;
pub mod schedule;
pub mod usage;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header::AUTHORIZATION};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rusqlite::Connection;
use tokio::signal::unix::{SignalKind, signal};

use crate::api::ErrorBody;
use crate::config::{EmbeddingModel, JobSettings, ServerConfig, check_listen_address};
use crate::embedding::{EngineState, Semantic};
use crate::model;
use crate::server::owner::OwnerGate;
use crate::server::usage::UsageBuffer;
use crate::store::jobs::BUILTIN_WORKER;
use crate::store::reader::DocsReader;
use crate::store::{Store, StoreError};

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Mutex<Store>>,
    pub owner_gate: Arc<OwnerGate>,
    pub jobs: Arc<JobSettings>,
    pub schedules: Arc<crate::config::ScheduleSettings>,
    pub semantic: Arc<Semantic>,
    pub usage: Arc<UsageBuffer>,
    pub prepare_budget: Duration,
    pub topics: Arc<crate::web::topics::TopicCache>,
    /// `None` for an in-memory store, which a second connection cannot see.
    pub docs_reader: Option<Arc<DocsReader>>,
}

pub const PREPARE_BUDGET: Duration = Duration::from_secs(15);

/// How long a stop waits for a scheduled export that is still running; under
/// systemd's default 90 s stop timeout.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Device {
    pub name: String,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub body: ErrorBody,
}

impl ApiError {
    pub fn new(status: StatusCode, error: &str, message: impl Into<String>) -> ApiError {
        ApiError {
            status,
            body: ErrorBody {
                error: error.to_string(),
                message: message.into(),
                current_version: None,
            },
        }
    }

    pub fn invalid(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, "invalid", message)
    }

    pub fn not_found(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::NOT_FOUND, "not_found", message)
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound(message) => ApiError::not_found(message),
            StoreError::Preparing(message) => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "preparing", message)
            }
            StoreError::NotPrepared { .. } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                "a passage was not prepared outside the store lock",
            ),
            StoreError::VersionConflict {
                id,
                current_version,
            } => {
                let mut api_error = ApiError::new(
                    StatusCode::CONFLICT,
                    "version_conflict",
                    format!("version conflict: {id} is now at version {current_version}"),
                );
                api_error.body.current_version = Some(current_version);

                api_error
            }
            StoreError::Invalid(message) => ApiError::invalid(message),
            StoreError::Busy(message) => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "store_busy", message)
            }
            StoreError::LeaseLost(message) => {
                ApiError::new(StatusCode::CONFLICT, "lease_lost", message)
            }
            StoreError::Sqlite(error) => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                error.to_string(),
            ),
            StoreError::Data(message) => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "store_error", message)
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if self.status == StatusCode::INTERNAL_SERVER_ERROR
            || self.status == StatusCode::SERVICE_UNAVAILABLE
        {
            eprintln!("ck serve: {}", self.body.message);
        }

        (self.status, Json(self.body)).into_response()
    }
}

pub async fn run_store<T, F>(state: &AppState, work: F) -> Result<T, ApiError>
where
    F: FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
    T: Send + 'static,
{
    let store = Arc::clone(&state.store);
    let result = tokio::task::spawn_blocking(move || {
        let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);

        work(&mut store)
    })
    .await
    .map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            format!("the store task failed: {error}"),
        )
    })?;

    result.map_err(ApiError::from)
}

/// Runs a read for the docs pages. With a docs reader it never touches the
/// shared store lock; without one (an in-memory store) it reads the store's own
/// connection in a snapshot.
pub async fn run_docs_read<T, F>(state: &AppState, work: F) -> Result<T, ApiError>
where
    F: FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    T: Send + 'static,
{
    let Some(reader) = state.docs_reader.as_ref().map(Arc::clone) else {
        return run_store(state, move |store| store.read_in_snapshot(work)).await;
    };
    let result = tokio::task::spawn_blocking(move || reader.read(work))
        .await
        .map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                format!("the docs read task failed: {error}"),
            )
        })?;

    result.map_err(ApiError::from)
}

pub async fn require_device(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let token = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(|token| token.to_string());

    let Some(token) = token else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing device token",
        ));
    };

    let name = run_store(&state, move |store| store.device_for_token(&token)).await?;
    let Some(name) = name else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "unknown or revoked device token",
        ));
    };

    request.extensions_mut().insert(Device { name });

    Ok(next.run(request).await)
}

pub const SESSION_BODY_LIMIT: usize = 8 * 1024 * 1024;
pub const JOB_RESULT_BODY_LIMIT: usize = 8 * 1024 * 1024;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/v1/status", get(routes::status))
        .route("/api/v1/search", get(routes::search))
        .route("/api/v1/records", post(routes::add))
        .route("/api/v1/records/{id}", get(routes::get_record))
        .route("/api/v1/records/{id}", put(routes::edit))
        .route("/api/v1/records/{id}/links", post(routes::link))
        .route("/api/v1/records/{id}/related", get(routes::related))
        .route("/api/v1/records/{id}/confirm", post(routes::confirm))
        .route("/api/v1/records/{id}/restore", post(routes::restore))
        .route("/api/v1/records/{id}/flag", post(flag::flag))
        .route(
            "/api/v1/sessions",
            post(routes::upload_session)
                .layer(axum::extract::DefaultBodyLimit::max(SESSION_BODY_LIMIT)),
        )
        .route("/api/v1/sessions", get(routes::list_sessions))
        .route("/api/v1/collect/runs", post(routes::report_collect_run))
        .route("/api/v1/jobs/claim", post(jobs::claim))
        .route("/api/v1/jobs/release", post(jobs::release))
        .route(
            "/api/v1/jobs/{id}/result",
            post(jobs::submit).layer(axum::extract::DefaultBodyLimit::max(JOB_RESULT_BODY_LIMIT)),
        )
        .route("/api/v1/jobs/{id}/fail", post(jobs::fail))
        .route("/api/v1/jobs/{id}/retry", post(jobs::retry))
        .route("/api/v1/consolidation/runs", post(consolidation::start))
        .route("/api/v1/consolidation/runs", get(consolidation::runs))
        .route(
            "/api/v1/consolidation/runs/{id}",
            get(consolidation::report),
        )
        .route(
            "/api/v1/consolidation/runs/{id}/revert",
            post(consolidation::revert),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_device,
        ))
        .merge(crate::web::router(state.clone()))
        .with_state(state)
}

pub fn serve(config: ServerConfig) -> Result<(), String> {
    // ServerConfig fields are public, so check again here: never all interfaces (D14).
    if config.listen.is_empty() {
        return Err("no listen address configured; set listen or pass --listen".to_string());
    }
    for address in &config.listen {
        check_listen_address(address)?;
    }

    let mut store = Store::open(&config.db)
        .map_err(|error| format!("cannot open database {}: {error}", config.db.display()))?;
    store
        .release_worker_leases(BUILTIN_WORKER, model::now())
        .map_err(|error| format!("cannot release the built-in worker's leases: {error}"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start the server runtime: {error}"))?;

    let result = runtime.block_on(run(config, store));
    // A scheduled export runs on a blocking thread. Bound the wait for it so a
    // slow `git push` cannot hold a stop past the service manager's own stop
    // timeout; the next run pushes what an interrupted one committed.
    runtime.shutdown_timeout(SHUTDOWN_GRACE);

    result
}

async fn run(config: ServerConfig, mut store: Store) -> Result<(), String> {
    let settings = Arc::new(config.jobs.clone());
    let schedules = Arc::new(config.schedules.clone());
    let initial = match config.embedding.model {
        EmbeddingModel::None => EngineState::Disabled,
        _ => EngineState::Loading,
    };
    let semantic = Semantic::new(config.embedding.model.name(), initial);
    store.set_semantic(Arc::clone(&semantic));
    let embedding_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    crate::embedding::sync::start(
        config.db.clone(),
        config.embedding.clone(),
        Arc::clone(&semantic),
        Arc::clone(&embedding_stop),
    );
    {
        let schedules_settings = config.schedules.clone();
        let now = model::now();
        store
            .prepare_schedules(&schedules_settings, now)
            .map_err(|error| format!("cannot prepare the schedules: {error}"))?;
    }
    let docs_reader = DocsReader::open(&config.db).map_err(|error| {
        format!(
            "cannot open the docs reader on {}: {error}",
            config.db.display()
        )
    })?;
    let state = AppState {
        store: Arc::new(Mutex::new(store)),
        owner_gate: Arc::new(OwnerGate::new()),
        jobs: Arc::clone(&settings),
        schedules,
        semantic,
        usage: Arc::new(UsageBuffer::new()),
        prepare_budget: PREPARE_BUDGET,
        topics: Arc::new(crate::web::topics::TopicCache::default()),
        docs_reader: Some(Arc::new(docs_reader)),
    };
    let app = router(state.clone());

    let mut listeners = Vec::new();
    for address in config.listen {
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .map_err(|error| format!("cannot listen on {address}: {error}"))?;
        let local = listener
            .local_addr()
            .map_err(|error| format!("cannot read the bound address: {error}"))?;
        println!("listening on http://{local}");
        listeners.push(listener);
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let flusher = usage::spawn_flusher(state.clone(), usage::FLUSH_EVERY, shutdown_rx.clone());
    let mut tasks = Vec::new();
    let mut tick_shutdown = shutdown_rx.clone();
    let tick_state = state.clone();
    let tick_settings = Arc::clone(&settings);
    let poll_secs = config.jobs.poll_secs.max(1);
    let poll = Duration::from_secs(poll_secs);
    let mut worker_stop: Option<Arc<std::sync::atomic::AtomicBool>> = None;
    if !config.providers.is_empty() {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let host = Arc::new(jobs::ServerHost {
            store: Arc::clone(&state.store),
            settings: Arc::clone(&settings),
        });
        let _workers = jobs::spawn_builtin_workers(
            host,
            config.providers.clone(),
            poll,
            config.jobs.workers,
            Arc::clone(&stop),
        );
        worker_stop = Some(stop);
    }

    let _ticker = tokio::spawn(async move {
        loop {
            let settings = Arc::clone(&tick_settings);
            let tick_state = tick_state.clone();
            if let Err(error) = run_store(&tick_state, move |store| {
                store.job_tick(&settings, model::now())
            })
            .await
            {
                eprintln!("ck serve: job tick: {}", error.body.message);
            }
            tokio::select! {
                _ = tick_shutdown.changed() => break,
                _ = tokio::time::sleep(poll) => {}
            }
        }
    });
    let _scheduler =
        schedule::spawn_scheduler(state.clone(), config.db.clone(), shutdown_rx.clone());
    for listener in listeners {
        let app = app.clone();
        let mut shutdown = shutdown_rx.clone();
        tasks.push(tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown.changed().await;
                })
                .await
        }));
    }

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = terminate_signal() => {},
    }

    if let Some(stop) = &worker_stop {
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    embedding_stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = shutdown_tx.send(true);
    let mut failure = None;
    for task in tasks {
        match task.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => failure = Some(format!("server failed: {error}")),
            Err(error) => failure = Some(format!("server task failed: {error}")),
        }
    }
    // Shutdown never cancels a running flush; it finishes and restores its counts.
    let _ = flusher.await;
    usage::final_flush(&state).await;
    if let Some(failure) = failure {
        return Err(failure);
    }

    Ok(())
}

async fn terminate_signal() {
    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            terminate.recv().await;
        }
        Err(_) => std::future::pending::<()>().await,
    }
}

#[cfg(test)]
pub(crate) fn test_state(store: Store) -> AppState {
    let semantic = store
        .semantic()
        .cloned()
        .unwrap_or_else(|| Semantic::new("test", EngineState::Disabled));
    AppState {
        store: Arc::new(Mutex::new(store)),
        owner_gate: Arc::new(OwnerGate::new()),
        jobs: Arc::new(JobSettings::default()),
        schedules: Arc::new(crate::config::ScheduleSettings::default()),
        semantic,
        usage: Arc::new(UsageBuffer::new()),
        prepare_budget: PREPARE_BUDGET,
        topics: Arc::new(crate::web::topics::TopicCache::default()),
        docs_reader: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(listen: &[&str], db: &std::path::Path) -> ServerConfig {
        ServerConfig {
            listen: listen.iter().map(|entry| entry.parse().unwrap()).collect(),
            db: db.to_path_buf(),
            jobs: Default::default(),
            providers: Vec::new(),
            schedules: crate::config::ScheduleSettings::default(),
            embedding: crate::config::EmbeddingConfig {
                model: crate::config::EmbeddingModel::None,
                dir: std::path::PathBuf::from("/nonexistent"),
            },
        }
    }

    #[test]
    fn lease_lost_maps_to_409() {
        let error = ApiError::from(StoreError::LeaseLost("x".to_string()));

        assert_eq!(error.status, StatusCode::CONFLICT);
        assert_eq!(error.body.error, "lease_lost");
    }

    #[test]
    fn serve_checks_listen_addresses_before_opening_the_database() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("ck.db");

        let error = serve(config(&[], &db)).unwrap_err();
        assert!(error.contains("no listen address"), "{error}");

        for wildcard in ["0.0.0.0:0", "[::]:0", "[::ffff:0.0.0.0]:0"] {
            let error = serve(config(&[wildcard], &db)).unwrap_err();
            assert!(error.contains("all interfaces"), "{wildcard}: {error}");
        }

        assert!(!db.exists());
    }
}
