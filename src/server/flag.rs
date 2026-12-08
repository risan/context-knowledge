use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;

use crate::api::{FlagRequest, FlagResponse};
use crate::correct::{MarkRequest, Origin};
use crate::model;
use crate::server::{ApiError, AppState, Device, run_store};
use crate::store::corrections::CorrectionRequest;

pub async fn flag(
    State(state): State<AppState>,
    Extension(device): Extension<Device>,
    Path(id): Path<String>,
    Json(request): Json<FlagRequest>,
) -> Result<(StatusCode, Json<FlagResponse>), ApiError> {
    let job = run_store(&state, move |store| {
        store.enqueue_correction(
            &CorrectionRequest {
                record: id,
                base_version: request.base_version,
                base_fingerprint: None,
                marks: MarkRequest::WholeRecord,
                note: request.note,
                origin: Origin::Agent {
                    device: device.name,
                },
            },
            model::now(),
        )
    })
    .await?;

    Ok((StatusCode::CREATED, Json(FlagResponse { job })))
}
