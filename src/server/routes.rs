use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;

use crate::api::{
    ConfirmRequest, EditRequest, LinkRequest, RecordView, RelatedResponse, RestoreRequest,
    SearchQuery, SearchResponse, StatusResponse, WriteResponse,
};
use crate::model::{self, Action, Change, Link, RecordState, validate_link_type};
use crate::repo;
use crate::server::{ApiError, AppState, Device, run_store};
use crate::store::StoreError;
use crate::store::search::SearchParams;

fn bad_request(error: String) -> ApiError {
    ApiError::invalid(error)
}

pub async fn status(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
) -> Result<Json<StatusResponse>, ApiError> {
    let records = run_store(&state, move |store| store.counts()).await?;

    Ok(Json(StatusResponse {
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        device: device.name,
        records,
    }))
}

pub async fn search(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchResponse>, ApiError> {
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
    let results = run_store(&state, move |store| store.search(&params)).await?;

    Ok(Json(SearchResponse {
        query: text,
        repo,
        all_repos: query.all_repos,
        history: query.history,
        results,
    }))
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
}

pub async fn get_record(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<VersionQuery>,
) -> Result<Json<RecordView>, ApiError> {
    let version = query.version;
    let wanted = id.clone();
    let view = run_store(&state, move |store| store.record_view(&wanted, version)).await?;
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
    let wanted = id.clone();
    let items = run_store(&state, move |store| store.related(&wanted)).await?;
    let Some(related) = items else {
        return Err(ApiError::not_found(format!("no record {id}")));
    };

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
