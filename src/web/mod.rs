pub mod actions;
pub mod auth;
pub mod consolidation;
pub mod diff;
pub mod docs;
pub mod markdown;
pub mod records;
pub mod topics;
pub mod view;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use maud::Markup;

use crate::server::{ApiError, AppState};

pub const WEB_DEVICE: &str = "@web";
pub const SESSION_COOKIE: &str = "ck_session";
pub const SESSION_HOURS: i64 = 12;
pub const FORM_LIMIT: usize = 1 << 20;
pub const LOGIN_LIMIT: usize = 16 * 1024;

const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

#[derive(Clone, Debug, Default)]
pub struct FormPairs(pub Vec<(String, String)>);

impl FormPairs {
    pub fn one(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    pub fn all(&self, key: &str) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Edited,
    Unchanged,
    Confirmed,
    Restored,
    Queued,
    Retried,
    Reverted,
    RevertRefused,
}

impl Notice {
    pub fn parse(text: &str) -> Option<Notice> {
        match text {
            "edited" => Some(Notice::Edited),
            "unchanged" => Some(Notice::Unchanged),
            "confirmed" => Some(Notice::Confirmed),
            "restored" => Some(Notice::Restored),
            "queued" => Some(Notice::Queued),
            "retried" => Some(Notice::Retried),
            "reverted" => Some(Notice::Reverted),
            "revert_refused" => Some(Notice::RevertRefused),
            _ => None,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Notice::Edited => "edited",
            Notice::Unchanged => "unchanged",
            Notice::Confirmed => "confirmed",
            Notice::Restored => "restored",
            Notice::Queued => "queued",
            Notice::Retried => "retried",
            Notice::Reverted => "reverted",
            Notice::RevertRefused => "revert_refused",
        }
    }

    pub fn text(&self) -> &'static str {
        match self {
            Notice::Edited => "Saved as a new confirmed version.",
            Notice::Unchanged => "Nothing changed.",
            Notice::Confirmed => "Confirmed; a new version records that.",
            Notice::Restored => "Restored as a new confirmed version.",
            Notice::Queued => "Correction queued; a worker applies it.",
            Notice::Retried => "Queued for another attempt.",
            Notice::Reverted => "Reverted as a new version.",
            Notice::RevertRefused => "Some changes were refused; reload the run to see why.",
        }
    }
}

#[derive(Debug)]
pub struct WebError {
    pub status: StatusCode,
    pub message: String,
}

impl WebError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> WebError {
        WebError {
            status,
            message: message.into(),
        }
    }
}

impl From<ApiError> for WebError {
    fn from(error: ApiError) -> WebError {
        if error.status == StatusCode::INTERNAL_SERVER_ERROR
            || error.status == StatusCode::SERVICE_UNAVAILABLE
        {
            eprintln!("ck serve: {}", error.body.message);
        }

        WebError {
            status: error.status,
            message: error.body.message,
        }
    }
}

impl From<crate::store::StoreError> for WebError {
    fn from(error: crate::store::StoreError) -> WebError {
        WebError::from(ApiError::from(error))
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        html_response(
            self.status,
            view::plain_layout("Error", view::error_body(&self.message)),
        )
    }
}

pub async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    response
}

pub fn html_response(status: StatusCode, body: Markup) -> Response {
    let mut response = body.0.into_response();
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );

    response
}

pub fn router(state: AppState) -> Router<AppState> {
    let protected = Router::new()
        .route("/", get(records::home))
        .route("/logout", post(auth::logout))
        .route("/records", get(records::list))
        .route("/records/{id}", get(records::record))
        .route("/records/{id}/diff", get(records::diff))
        .route(
            "/records/{id}/edit",
            get(records::edit_form).post(actions::edit),
        )
        .route("/records/{id}/confirm", post(actions::confirm))
        .route("/records/{id}/restore", post(actions::restore))
        .route("/records/{id}/corrections", post(actions::mark))
        .route("/records/{id}/jobs/{job}/retry", post(actions::retry))
        .route("/consolidation", get(consolidation::runs))
        .route("/consolidation/{run}", get(consolidation::run))
        .route(
            "/consolidation/{run}/revert",
            post(consolidation::revert_run),
        )
        .route(
            "/consolidation/{run}/changes/{seq}/revert",
            post(consolidation::revert_change),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::require_session,
        ));

    // The docs routes read their session on the docs reader, not the shared
    // store lock; every other route keeps the store lane.
    let docs = Router::new()
        .route("/docs", get(docs::index))
        .route("/docs/{*scope}", get(docs::scope_page))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::require_docs_session,
        ));

    Router::new()
        .route("/login", get(auth::login_page))
        .route(
            "/login",
            post(auth::login).layer(DefaultBodyLimit::max(LOGIN_LIMIT)),
        )
        .merge(protected)
        .merge(docs)
        .layer(axum::middleware::from_fn(security_headers))
}
