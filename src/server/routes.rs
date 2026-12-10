use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;

use crate::api::{
    CollectRunReport, CollectRunView, ConfirmRequest, EditRequest, LinkRequest, MAX_TOUCHED_REPOS,
    RecordView, RelatedResponse, RestoreRequest, SearchQuery, SearchResponse, SessionListQuery,
    SessionListResponse, SessionUpload, StatusResponse, UploadResponse, WriteResponse,
};
use crate::model::{self, Action, Change, Link, RecordState, validate_link_type};
use crate::repo;
use crate::server::{ApiError, AppState, Device, run_store};
use crate::store::StoreError;
use crate::store::search::SearchParams;
use crate::store::sessions::SessionMeta;

fn bad_request(error: String) -> ApiError {
    ApiError::invalid(error)
}

pub async fn status(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
) -> Result<Json<StatusResponse>, ApiError> {
    let _ = crate::server::usage::flush(&state).await;
    let settings = std::sync::Arc::clone(&state.jobs);
    let (records, jobs) = run_store(&state, move |store| {
        let records = store.counts()?;
        let jobs = store.jobs_status(&settings, model::now())?;

        Ok((records, jobs))
    })
    .await?;
    let sessions = run_store(&state, move |store| store.session_counts()).await?;
    let runs = run_store(&state, move |store| store.collect_runs()).await?;
    let pending = run_store(&state, move |store| store.embedding_pending()).await?;
    let embedding = state.semantic.status(pending);
    let usage = run_store(&state, move |store| store.usage_status(5)).await?;
    let schedules_settings = std::sync::Arc::clone(&state.schedules);
    let (schedules, consolidation) = run_store(&state, move |store| {
        let schedules = store.schedule_status(&schedules_settings, model::now())?;
        let consolidation = Some(store.consolidation_status(model::now())?);

        Ok((schedules, consolidation))
    })
    .await?;
    let process = crate::server::memory::process_memory();

    Ok(Json(StatusResponse {
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        device: device.name,
        records,
        collection: crate::api::CollectionStatus { sessions, runs },
        jobs,
        embedding: Some(embedding),
        usage: Some(usage),
        process,
        schedules,
        consolidation,
    }))
}

fn check_chars(value: &str, field: &str, limit: usize) -> Result<(), ApiError> {
    let length = value.chars().count();
    if length == 0 || length > limit || value.contains(char::is_control) {
        return Err(ApiError::invalid(format!(
            "{field} must be 1 to {limit} characters without control characters"
        )));
    }

    Ok(())
}

fn check_bytes(value: &str, field: &str, limit: usize) -> Result<(), ApiError> {
    let length = value.len();
    if length == 0 || length > limit || value.contains(char::is_control) {
        return Err(ApiError::invalid(format!(
            "{field} must be 1 to {limit} bytes without control characters"
        )));
    }

    Ok(())
}

pub async fn upload_session(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Json(upload): Json<SessionUpload>,
) -> Result<Json<UploadResponse>, ApiError> {
    check_chars(&upload.session, "session", 300)?;
    if let Some(parent) = &upload.parent {
        check_chars(parent, "parent", 300)?;
    }
    check_bytes(&upload.cwd, "cwd", 4096)?;
    let repo = match &upload.repo {
        Some(repo) => Some(
            repo::canonical_identity(repo)
                .ok_or_else(|| ApiError::invalid(format!("repo {repo} is not a repo identity")))?,
        ),
        None => None,
    };
    if upload.touched_repos.len() > MAX_TOUCHED_REPOS {
        return Err(ApiError::invalid("at most 20 touched repos per upload"));
    }
    let mut touched_repos = Vec::with_capacity(upload.touched_repos.len());
    for entry in &upload.touched_repos {
        let identity = repo::canonical_identity(entry).ok_or_else(|| {
            ApiError::invalid(format!("touched repo {entry} is not a repo identity"))
        })?;
        touched_repos.push(identity);
    }
    if upload.first_turn < 0 {
        return Err(ApiError::invalid("first_turn must not be negative"));
    }
    if upload.turns.len() > 1000 {
        return Err(ApiError::invalid("at most 1000 turns per upload"));
    }
    for turn in &upload.turns {
        if turn.text.len() > 70_000 {
            return Err(ApiError::invalid("turn text must be at most 70000 bytes"));
        }
    }

    let meta = SessionMeta {
        harness: upload.harness,
        native_id: upload.session,
        parent: upload.parent,
        cwd: upload.cwd,
        repo,
        started_at: upload.started_at,
    };
    let name = device.name;
    let response = run_store(&state, move |store| {
        store.append_upload(
            &name,
            &meta,
            upload.first_turn,
            &upload.turns,
            &touched_repos,
            model::now(),
        )
    })
    .await?;

    Ok(Json(response))
}

pub async fn list_sessions(
    State(state): State<AppState>,
    Query(query): Query<SessionListQuery>,
) -> Result<Json<SessionListResponse>, ApiError> {
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::invalid("limit must be 1 to 500"));
    }
    let pending = query.pending;
    let sessions = run_store(&state, move |store| store.list_sessions(pending, limit)).await?;

    Ok(Json(SessionListResponse { sessions }))
}

pub async fn report_collect_run(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Json(report): Json<CollectRunReport>,
) -> Result<Json<CollectRunView>, ApiError> {
    if report.harnesses.len() > model::Harness::ALL.len() {
        return Err(ApiError::invalid(format!(
            "at most {} harness reports",
            model::Harness::ALL.len()
        )));
    }
    if report.unknown_format_sessions.len() > 20 {
        return Err(ApiError::invalid("at most 20 unknown-format sessions"));
    }
    if report.errors.len() > 10 {
        return Err(ApiError::invalid("at most 10 errors"));
    }
    for error in &report.errors {
        if error.chars().count() > 500 {
            return Err(ApiError::invalid(
                "each error must be at most 500 characters",
            ));
        }
    }

    let name = device.name;
    let view = run_store(&state, move |store| {
        store.record_collect_run(&name, &report, model::now())
    })
    .await?;

    Ok(Json(view))
}

pub async fn search_response(
    state: &AppState,
    query: SearchQuery,
) -> Result<SearchResponse, ApiError> {
    let text = query.q.trim().to_string();
    if text.is_empty() || text.chars().count() > 1000 {
        return Err(ApiError::invalid("query must be 1 to 1000 characters"));
    }

    let repo =
        match query.repo {
            Some(repo) => Some(repo::canonical_identity(&repo).ok_or_else(|| {
                ApiError::invalid(format!("repo {repo:?} is not a repo identity"))
            })?),
            None => None,
        };

    let limit = query.limit.unwrap_or(5);
    if !(1..=50).contains(&limit) {
        return Err(ApiError::invalid("limit must be 1 to 50"));
    }

    let params = SearchParams {
        query: text.clone(),
        repo: repo.clone(),
        all_repos: query.all_repos,
        history: query.history,
        limit,
    };
    let semantic_requested = query.semantic;
    let semantic = std::sync::Arc::clone(&state.semantic);
    let query_text = text.clone();
    let query_vector = tokio::task::spawn_blocking(move || semantic.query(&query_text))
        .await
        .map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                format!("the store task failed: {error}"),
            )
        })?;
    let outcome = run_store(state, move |store| {
        store.search_hybrid_with(&params, model::now(), query_vector)
    })
    .await?;
    let fallback = outcome.fallback.is_some();
    let results = outcome
        .hits
        .into_iter()
        .map(|mut hit| {
            // An older client cannot parse `semantic`; give it a kind it knows.
            if !semantic_requested && hit.match_kind == crate::api::MatchKind::Semantic {
                hit.match_kind = crate::api::MatchKind::Keyword;
            }

            hit
        })
        .collect();

    Ok(SearchResponse {
        query: text,
        repo,
        all_repos: query.all_repos,
        history: query.history,
        results,
        fallback,
        fallback_reason: outcome.fallback,
    })
}

pub async fn search(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchResponse>, ApiError> {
    let generation = run_store(&state, move |store| store.usage_generation()).await?;
    let response = search_response(&state, query).await?;
    let now = model::now();
    state.usage.count(
        response.results.iter().map(|hit| hit.id.as_str()),
        crate::server::usage::UseKind::Search,
        now,
        generation,
    );
    if response.results.is_empty() {
        state.usage.zero_result(crate::store::usage::ZeroResult {
            query: response.query.clone(),
            repo: response.repo.clone(),
            all_repos: response.all_repos,
            history: response.history,
            device: device.name,
            at: now,
        });
    }

    Ok(Json(response))
}

pub async fn add(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Json(content): Json<crate::model::RecordContent>,
) -> Result<(StatusCode, Json<WriteResponse>), ApiError> {
    let content = content.normalize().map_err(bad_request)?;
    let name = device.name;
    let record = run_store(&state, move |store| {
        let record_state = RecordState::new_from_client(content, &name, model::now());
        let change = Change {
            action: Action::Add,
            device: Some(name),
            restored_from: None,
        };

        store.create_record(record_state, &change)
    })
    .await?;
    let view = run_store(&state, move |store| store.view_of(&record)).await?;

    Ok((
        StatusCode::CREATED,
        Json(WriteResponse {
            changed: true,
            record: view,
        }),
    ))
}

pub async fn edit(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Path(id): Path<String>,
    Json(request): Json<EditRequest>,
) -> Result<Json<WriteResponse>, ApiError> {
    let content = request.content.normalize().map_err(bad_request)?;
    let base_version = request.base_version;
    let name = device.name;

    let (record, changed) = run_store(&state, move |store| {
        let Some(head) = store.get_record(&id)? else {
            return Err(StoreError::NotFound(format!("no record {id}")));
        };
        if head.version != base_version {
            return Err(StoreError::VersionConflict {
                id: id.clone(),
                current_version: head.version,
            });
        }
        if head.state.content == content {
            return Ok((head, false));
        }

        let state_model = head.state.client_edit(content, &name, model::now());
        let change = Change {
            action: Action::Edit,
            device: Some(name),
            restored_from: None,
        };
        let result = store.write_version(&id, base_version, state_model, &change)?;

        Ok((result.record, result.changed))
    })
    .await?;
    let view = run_store(&state, move |store| store.view_of(&record)).await?;

    Ok(Json(WriteResponse {
        changed,
        record: view,
    }))
}

pub async fn link(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Path(id): Path<String>,
    Json(request): Json<LinkRequest>,
) -> Result<Json<WriteResponse>, ApiError> {
    let link_type = validate_link_type(&request.link_type).map_err(bad_request)?;
    if request.target == id {
        return Err(ApiError::invalid("cannot link a record to itself"));
    }
    let base_version = request.base_version;
    let target = request.target;
    let name = device.name;

    let (record, changed) = run_store(&state, move |store| {
        let Some(head) = store.get_record(&id)? else {
            return Err(StoreError::NotFound(format!("no record {id}")));
        };
        if head.version != base_version {
            return Err(StoreError::VersionConflict {
                id: id.clone(),
                current_version: head.version,
            });
        }

        let state_model = head.state.with_link(Link {
            link_type: link_type.clone(),
            target: target.clone(),
        });
        let change = Change {
            action: Action::Link,
            device: Some(name),
            restored_from: None,
        };
        let result = store.write_version(&id, base_version, state_model, &change)?;

        Ok((result.record, result.changed))
    })
    .await?;
    let view = run_store(&state, move |store| store.view_of(&record)).await?;

    Ok(Json(WriteResponse {
        changed,
        record: view,
    }))
}

#[derive(Deserialize)]
pub struct VersionQuery {
    version: Option<i64>,
    #[serde(default)]
    usage: bool,
}

pub async fn get_record(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<VersionQuery>,
) -> Result<Json<RecordView>, ApiError> {
    let version = query.version;
    let generation = if query.usage {
        Some(run_store(&state, move |store| store.usage_generation()).await?)
    } else {
        None
    };
    let wanted = id.clone();
    let view = run_store(&state, move |store| store.record_view(&wanted, version)).await?;
    if let (Some(generation), Some(_)) = (generation, &view) {
        state.usage.count(
            std::iter::once(id.as_str()),
            crate::server::usage::UseKind::Get,
            model::now(),
            generation,
        );
    }
    let Some(view) = view else {
        let message = match version {
            Some(version) => format!("record {id} has no version {version}"),
            None => format!("no record {id}"),
        };

        return Err(ApiError::not_found(message));
    };

    Ok(Json(view))
}

pub async fn related(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<RelatedResponse>, ApiError> {
    let generation = run_store(&state, move |store| store.usage_generation()).await?;
    let wanted = id.clone();
    let items = run_store(&state, move |store| store.related(&wanted)).await?;
    let Some(related) = items else {
        return Err(ApiError::not_found(format!("no record {id}")));
    };
    state.usage.count(
        related.iter().map(|item| item.id.as_str()),
        crate::server::usage::UseKind::Related,
        model::now(),
        generation,
    );

    Ok(Json(RelatedResponse { id, related }))
}

pub async fn confirm(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Path(id): Path<String>,
    Json(request): Json<ConfirmRequest>,
) -> Result<Json<WriteResponse>, ApiError> {
    state
        .owner_gate
        .verify(&state, request.owner_password)
        .await?;

    let note = request
        .note
        .map(|note| note.trim().to_string())
        .filter(|note| !note.is_empty());
    if note
        .as_ref()
        .is_some_and(|note| note.chars().count() > 2000)
    {
        return Err(ApiError::invalid("note must be at most 2000 characters"));
    }

    let base_version = request.base_version;
    let name = device.name;
    let (record, changed) = run_store(&state, move |store| {
        let Some(head) = store.get_record(&id)? else {
            return Err(StoreError::NotFound(format!("no record {id}")));
        };
        if head.version != base_version {
            return Err(StoreError::VersionConflict {
                id: id.clone(),
                current_version: head.version,
            });
        }

        let state_model = head.state.owner_confirm(note, model::now());
        let change = Change {
            action: Action::Confirm,
            device: Some(name),
            restored_from: None,
        };
        let result = store.write_version(&id, base_version, state_model, &change)?;

        Ok((result.record, result.changed))
    })
    .await?;
    let view = run_store(&state, move |store| store.view_of(&record)).await?;

    Ok(Json(WriteResponse {
        changed,
        record: view,
    }))
}

pub async fn restore(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Path(id): Path<String>,
    Json(request): Json<RestoreRequest>,
) -> Result<Json<WriteResponse>, ApiError> {
    state
        .owner_gate
        .verify(&state, request.owner_password)
        .await?;

    let base_version = request.base_version;
    let version = request.version;
    let name = device.name;
    let (record, changed) = run_store(&state, move |store| {
        let Some(head) = store.get_record(&id)? else {
            return Err(StoreError::NotFound(format!("no record {id}")));
        };
        if head.version != base_version {
            return Err(StoreError::VersionConflict {
                id: id.clone(),
                current_version: head.version,
            });
        }
        let Some(old) = store.get_version(&id, version)? else {
            return Err(StoreError::NotFound(format!(
                "record {id} has no version {version}"
            )));
        };
        if version == head.version {
            return Err(StoreError::Invalid(format!(
                "version {version} is the current version of {id}"
            )));
        }

        let change = Change {
            action: Action::Restore,
            device: Some(name),
            restored_from: Some(version),
        };
        let result = store.write_version(&id, base_version, old.state, &change)?;

        Ok((result.record, result.changed))
    })
    .await?;
    let view = run_store(&state, move |store| store.view_of(&record)).await?;

    Ok(Json(WriteResponse {
        changed,
        record: view,
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::api::SearchQuery;
    use crate::embedding::{GatedEmbedder, Semantic};
    use crate::model::Status;
    use crate::model::{Action, Change, RecordContent, RecordState};
    use crate::server::test_state;
    use crate::store::Store;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn query_embedding_runs_outside_the_store_lock() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(&temp.path().join("ck.db")).unwrap();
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
                RecordState::new_from_client(content, "dev", model::now()),
                &Change {
                    action: Action::Add,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        let (gated, texts, permits) = GatedEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(gated));
        store.set_semantic(Arc::clone(&semantic));
        let state = test_state(store);
        let search_state = state.clone();
        let query = SearchQuery {
            q: "monday".to_string(),
            repo: None,
            all_repos: false,
            history: false,
            semantic: true,
            limit: Some(5),
        };
        let handler =
            tokio::spawn(async move { super::search_response(&search_state, query).await });
        let _ = texts
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the query embedding starts");
        let write_state = state.clone();
        let write = tokio::spawn(async move {
            run_store(&write_state, |store| {
                store.create_record(
                    RecordState::new_from_client(
                        RecordContent {
                            kind: "fact".to_string(),
                            title: "During the lock".to_string(),
                            body: "a write".to_string(),
                            aliases: Vec::new(),
                            scope: "global".to_string(),
                            valid_from: None,
                            valid_until: None,
                        },
                        "dev",
                        model::now(),
                    ),
                    &Change {
                        action: Action::Add,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
            })
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), write)
            .await
            .expect("the store lock was held during the query embedding")
            .unwrap()
            .unwrap();
        permits.send(()).unwrap();
        let response = tokio::time::timeout(std::time::Duration::from_secs(5), handler)
            .await
            .expect("the search answered")
            .unwrap()
            .unwrap();
        let params = SearchParams {
            query: "monday".to_string(),
            repo: None,
            all_repos: false,
            history: false,
            limit: 5,
        };
        permits.send(()).unwrap();
        let inside = run_store(&state, move |store| {
            store.search_hybrid(&params, model::now())
        })
        .await
        .unwrap();

        assert_eq!(response.results, inside.hits);
        assert_eq!(response.fallback, inside.fallback.is_some());
        assert_eq!(response.results[0].status, Status::Unverified);
    }
}
