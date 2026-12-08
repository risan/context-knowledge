use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use jiff::Timestamp;

use crate::correct::{MarkRequest, Origin};
use crate::model::{self, RecordContent};
use crate::server::{AppState, run_store};
use crate::store::StoreError;
use crate::store::corrections::CorrectionRequest;
use crate::store::web::{OwnerChange, OwnerOutcome};
use crate::web::auth::WebSession;
use crate::web::view::EditValues;
use crate::web::{FormPairs, Notice, WEB_DEVICE, WebError, html_response, view};

const MAX_NOTE_CHARS: usize = 2000;

fn valid_id(id: &str) -> Result<(), WebError> {
    if crate::ids::is_valid_id(id) {
        return Ok(());
    }

    Err(WebError::new(
        StatusCode::NOT_FOUND,
        format!("no record {id}"),
    ))
}

fn form_i64(form: &FormPairs, key: &str) -> Result<i64, WebError> {
    form.one(key)
        .and_then(|value| value.trim().parse::<i64>().ok())
        .ok_or_else(|| WebError::new(StatusCode::BAD_REQUEST, format!("{key} must be a number")))
}

fn form_string(form: &FormPairs, key: &str) -> Result<String, WebError> {
    form.one(key)
        .map(str::to_string)
        .ok_or_else(|| WebError::new(StatusCode::BAD_REQUEST, format!("{key} is missing")))
}

fn notice_redirect(id: &str, notice: Notice) -> Response {
    Redirect::to(&format!("/records/{id}?notice={}", notice.code())).into_response()
}

fn time_input(text: &str) -> Result<Option<Timestamp>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }

    model::parse_time_input(text).map(Some)
}

fn edit_content(values: &EditValues) -> Result<RecordContent, String> {
    let aliases: Vec<String> = values
        .aliases
        .lines()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
        .map(str::to_string)
        .collect();

    RecordContent {
        kind: values.kind.clone(),
        title: values.title.clone(),
        body: values.body.replace("\r\n", "\n"),
        aliases,
        scope: values.scope.clone(),
        valid_from: time_input(&values.valid_from)?,
        valid_until: time_input(&values.valid_until)?,
    }
    .normalize()
}

fn edit_refill(
    session: &WebSession,
    id: &str,
    values: &EditValues,
    base_version: i64,
    base_fingerprint: &str,
    status: StatusCode,
    message: &str,
) -> Response {
    html_response(
        status,
        view::layout(
            "Edit",
            session,
            view::Section::Records,
            None,
            view::edit_body(
                session,
                id,
                values,
                base_version,
                base_fingerprint,
                Some(message),
            ),
        ),
    )
}

pub async fn edit(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Extension(form): Extension<FormPairs>,
    Path(id): Path<String>,
) -> Result<Response, WebError> {
    valid_id(&id)?;
    let base_version = form_i64(&form, "base_version")?;
    let base_fingerprint = form_string(&form, "base_fingerprint")?;
    let values = EditValues {
        kind: form.one("kind").unwrap_or("").to_string(),
        title: form.one("title").unwrap_or("").to_string(),
        scope: form.one("scope").unwrap_or("").to_string(),
        aliases: form.one("aliases").unwrap_or("").to_string(),
        valid_from: form.one("valid_from").unwrap_or("").to_string(),
        valid_until: form.one("valid_until").unwrap_or("").to_string(),
        body: form.one("body").unwrap_or("").to_string(),
    };
    let content = match edit_content(&values) {
        Ok(content) => content,
        Err(message) => {
            return Ok(edit_refill(
                &session,
                &id,
                &values,
                base_version,
                &base_fingerprint,
                StatusCode::BAD_REQUEST,
                &message,
            ));
        }
    };

    let wanted = id.clone();
    let form_fingerprint = base_fingerprint.clone();
    let result = run_store(&state, move |store| {
        store.owner_change(
            &wanted,
            base_version,
            &base_fingerprint,
            OwnerChange::Edit(content),
            WEB_DEVICE,
            model::now(),
        )
    })
    .await;

    match result {
        Ok(OwnerOutcome::Unchanged) => Ok(notice_redirect(&id, Notice::Unchanged)),
        Ok(OwnerOutcome::Written { .. }) => Ok(notice_redirect(&id, Notice::Edited)),
        Err(error) if error.body.error == "version_conflict" => {
            let current_version = error.body.current_version.unwrap_or(base_version);
            let message = format!(
                "the record changed while you edited (now version {current_version}); your text is below"
            );

            Ok(edit_refill(
                &session,
                &id,
                &values,
                base_version,
                &form_fingerprint,
                StatusCode::CONFLICT,
                &message,
            ))
        }
        Err(error) if error.body.error == "invalid" => Ok(edit_refill(
            &session,
            &id,
            &values,
            base_version,
            &form_fingerprint,
            StatusCode::BAD_REQUEST,
            &error.body.message,
        )),
        Err(error) => Err(WebError::from(error)),
    }
}

pub async fn confirm(
    State(state): State<AppState>,
    Extension(_session): Extension<WebSession>,
    Extension(form): Extension<FormPairs>,
    Path(id): Path<String>,
) -> Result<Response, WebError> {
    valid_id(&id)?;
    let base_version = form_i64(&form, "base_version")?;
    let base_fingerprint = form_string(&form, "base_fingerprint")?;
    let note = form
        .one("note")
        .map(|note| note.trim().to_string())
        .filter(|note| !note.is_empty());
    if note
        .as_ref()
        .is_some_and(|note| note.chars().count() > MAX_NOTE_CHARS)
    {
        return Err(WebError::new(
            StatusCode::BAD_REQUEST,
            "note must be at most 2000 characters",
        ));
    }

    let wanted = id.clone();
    let result = run_store(&state, move |store| {
        store.owner_change(
            &wanted,
            base_version,
            &base_fingerprint,
            OwnerChange::Confirm(note),
            WEB_DEVICE,
            model::now(),
        )
    })
    .await;

    match result {
        Ok(_) => Ok(notice_redirect(&id, Notice::Confirmed)),
        Err(error) if error.body.error == "version_conflict" => Err(WebError::new(
            StatusCode::CONFLICT,
            "the record changed; reload it",
        )),
        Err(error) => Err(WebError::from(error)),
    }
}

pub async fn restore(
    State(state): State<AppState>,
    Extension(_session): Extension<WebSession>,
    Extension(form): Extension<FormPairs>,
    Path(id): Path<String>,
) -> Result<Response, WebError> {
    valid_id(&id)?;
    let base_version = form_i64(&form, "base_version")?;
    let base_fingerprint = form_string(&form, "base_fingerprint")?;
    let version = form_i64(&form, "version")?;
    let version_fingerprint = form_string(&form, "version_fingerprint")?;

    let wanted = id.clone();
    let result = run_store(&state, move |store| {
        store.owner_change(
            &wanted,
            base_version,
            &base_fingerprint,
            OwnerChange::Restore {
                version,
                version_fingerprint,
            },
            WEB_DEVICE,
            model::now(),
        )
    })
    .await;

    match result {
        Ok(_) => Ok(notice_redirect(&id, Notice::Restored)),
        Err(error) if error.status == StatusCode::NOT_FOUND => {
            Err(WebError::new(StatusCode::NOT_FOUND, error.body.message))
        }
        Err(error) if error.body.error == "invalid" => {
            Err(WebError::new(StatusCode::BAD_REQUEST, error.body.message))
        }
        Err(error) if error.body.error == "version_conflict" => Err(WebError::new(
            StatusCode::CONFLICT,
            "the record changed; reload it",
        )),
        Err(error) => Err(WebError::from(error)),
    }
}

pub async fn mark(
    State(state): State<AppState>,
    Extension(_session): Extension<WebSession>,
    Extension(form): Extension<FormPairs>,
    Path(id): Path<String>,
) -> Result<Response, WebError> {
    valid_id(&id)?;
    let base_version = form_i64(&form, "base_version")?;
    let base_fingerprint = form_string(&form, "base_fingerprint")?;
    let mut lines = Vec::new();
    for value in form.all("line") {
        lines.push(
            value
                .trim()
                .parse::<usize>()
                .map_err(|_| WebError::new(StatusCode::BAD_REQUEST, "line must be a number"))?,
        );
    }
    let title = form.one("title").is_some();
    let note = form.one("note").unwrap_or("").to_string();

    let wanted = id.clone();
    let result = run_store(&state, move |store| {
        store.enqueue_correction(
            &CorrectionRequest {
                record: wanted,
                base_version,
                base_fingerprint: Some(base_fingerprint),
                marks: MarkRequest::Lines { title, lines },
                note,
                origin: Origin::Owner,
            },
            model::now(),
        )
    })
    .await;

    match result {
        Ok(_) => Ok(notice_redirect(&id, Notice::Queued)),
        Err(error) if error.body.error == "invalid" => {
            Err(WebError::new(StatusCode::BAD_REQUEST, error.body.message))
        }
        Err(error) if error.body.error == "version_conflict" => Err(WebError::new(
            StatusCode::CONFLICT,
            "the record changed since you marked it; reload and mark again",
        )),
        Err(error) => Err(WebError::from(error)),
    }
}

pub async fn retry(
    State(state): State<AppState>,
    Extension(_session): Extension<WebSession>,
    Path((id, job)): Path<(String, i64)>,
) -> Result<Response, WebError> {
    valid_id(&id)?;
    let wanted = id.clone();
    let result = run_store(&state, move |store| {
        let Some(correction) = store.correction_job(job)? else {
            return Err(StoreError::NotFound(format!("no correction job {job}")));
        };
        if correction.progress.record != wanted {
            return Err(StoreError::NotFound(format!(
                "no correction job {job} of {wanted}"
            )));
        }

        store.retry_job(job, model::now())
    })
    .await;

    match result {
        Ok(_) => Ok(notice_redirect(&id, Notice::Retried)),
        Err(error) if error.status == StatusCode::NOT_FOUND => {
            Err(WebError::new(StatusCode::NOT_FOUND, error.body.message))
        }
        Err(error) if error.body.error == "invalid" => {
            Err(WebError::new(StatusCode::BAD_REQUEST, error.body.message))
        }
        Err(error) => Err(WebError::from(error)),
    }
}
