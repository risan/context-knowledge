use axum::body::{Body, Bytes};
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use jiff::SignedDuration;

use crate::ids;
use crate::model;
use crate::server::{AppState, run_docs_read, run_store};
use crate::store::web::web_session_valid;
use crate::web::{
    FORM_LIMIT, FormPairs, SESSION_COOKIE, SESSION_HOURS, WebError, html_response, view,
};

#[derive(Clone, Debug)]
pub struct WebSession {
    pub token_hash: String,
    pub csrf: String,
}

pub fn csrf_token(token: &str) -> String {
    ids::token_hash(&format!("csrf:{token}"))
}

fn csrf_matches(given: Option<&str>, expected: &str) -> bool {
    let Some(given) = given else {
        return false;
    };
    let given = given.as_bytes();
    let expected = expected.as_bytes();
    if given.len() != expected.len() {
        return false;
    }

    given
        .iter()
        .zip(expected)
        .fold(0u8, |difference, (left, right)| difference | (left ^ right))
        == 0
}

fn origin_allowed(origin: Option<&str>, host: Option<&str>) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    let Some((_, authority)) = origin.split_once("://") else {
        return false;
    };
    let Some(host) = host else {
        return false;
    };

    !authority.is_empty() && authority.eq_ignore_ascii_case(host)
}

fn cookie_value(header: &str, name: &str) -> Option<String> {
    header
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_string())
}

fn session_token(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        if let Some(token) = value
            .to_str()
            .ok()
            .and_then(|text| cookie_value(text, SESSION_COOKIE))
            && !token.is_empty()
        {
            return Some(token);
        }
    }

    None
}

fn check_origin(headers: &HeaderMap) -> Result<(), WebError> {
    let origin = headers
        .get(header::ORIGIN)
        .map(|value| value.to_str().unwrap_or(""));
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    if origin_allowed(origin, host) {
        return Ok(());
    }

    Err(WebError::new(
        StatusCode::FORBIDDEN,
        "request from another site refused",
    ))
}

fn parse_form(headers: &HeaderMap, bytes: &[u8]) -> Result<Vec<(String, String)>, WebError> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let media_type = content_type.split(';').next().unwrap_or("").trim();
    if media_type != "application/x-www-form-urlencoded" {
        return Err(WebError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "send the form as application/x-www-form-urlencoded",
        ));
    }

    serde_urlencoded::from_bytes::<Vec<(String, String)>>(bytes)
        .map_err(|_| WebError::new(StatusCode::BAD_REQUEST, "the form could not be read"))
}

fn not_logged_in(request: &Request) -> Response {
    if request.method() == Method::GET || request.method() == Method::HEAD {
        return Redirect::to("/login").into_response();
    }

    WebError::new(StatusCode::UNAUTHORIZED, "log in first").into_response()
}

/// Which connection validates the session cookie. The docs routes read it on
/// the docs reader, so they never wait for the shared store lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionLane {
    Store,
    Docs,
}

/// Checks the session cookie and, for a form post, its Origin and CSRF token.
/// Both live here so no handler can skip them.
pub async fn require_session(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    check_session(state, request, next, SessionLane::Store).await
}

/// The same checks as `require_session`, reading the session on the docs reader.
pub async fn require_docs_session(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    check_session(state, request, next, SessionLane::Docs).await
}

async fn check_session(
    state: AppState,
    mut request: Request,
    next: Next,
    lane: SessionLane,
) -> Response {
    let Some(token) = session_token(request.headers()) else {
        return not_logged_in(&request);
    };
    let token_hash = ids::token_hash(&token);
    let hash = token_hash.clone();
    let valid = match lane {
        SessionLane::Store => {
            run_store(&state, move |store| {
                store.web_session_valid(&hash, model::now())
            })
            .await
        }
        SessionLane::Docs => {
            run_docs_read(&state, move |conn| {
                web_session_valid(conn, &hash, model::now())
            })
            .await
        }
    };
    let valid = match valid {
        Ok(valid) => valid,
        Err(error) => {
            return WebError::from(error).into_response();
        }
    };
    if !valid {
        return not_logged_in(&request);
    }
    let csrf = csrf_token(&token);

    if request.method() != Method::GET && request.method() != Method::HEAD {
        if let Err(error) = check_origin(request.headers()) {
            return error.into_response();
        }
        let (mut parts, body) = std::mem::take(&mut request).into_parts();
        let bytes = match axum::body::to_bytes(body, FORM_LIMIT).await {
            Ok(bytes) => bytes,
            Err(_) => {
                return WebError::new(StatusCode::PAYLOAD_TOO_LARGE, "the form is too large")
                    .into_response();
            }
        };
        let pairs = match parse_form(&parts.headers, &bytes) {
            Ok(pairs) => pairs,
            Err(error) => return error.into_response(),
        };
        let given = pairs
            .iter()
            .find(|(key, _)| key == "csrf")
            .map(|(_, value)| value.as_str());
        if !csrf_matches(given, &csrf) {
            return WebError::new(
                StatusCode::FORBIDDEN,
                "the form expired; reload the page and try again",
            )
            .into_response();
        }
        parts.extensions.insert(FormPairs(pairs));
        parts.extensions.insert(WebSession { token_hash, csrf });
        request = Request::from_parts(parts, Body::empty());
    } else {
        request
            .extensions_mut()
            .insert(WebSession { token_hash, csrf });
    }

    next.run(request).await
}

pub async fn login_page() -> Response {
    html_response(
        StatusCode::OK,
        view::plain_layout("Log in", view::login_form(None)),
    )
}

pub async fn login(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    match login_inner(&state, &headers, &body).await {
        Ok(response) => response,
        Err((status, message)) => html_response(
            status,
            view::plain_layout("Log in", view::login_form(Some(&message))),
        ),
    }
}

type LoginFailure = (StatusCode, String);

fn login_failure(error: WebError) -> LoginFailure {
    (error.status, error.message)
}

async fn login_inner(
    state: &AppState,
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<Response, LoginFailure> {
    check_origin(headers).map_err(login_failure)?;
    let pairs = parse_form(headers, body).map_err(login_failure)?;
    let password = pairs
        .iter()
        .find(|(key, _)| key == "password")
        .map(|(_, value)| value.clone())
        .filter(|value| !value.is_empty())
        .ok_or((
            StatusCode::BAD_REQUEST,
            "enter the owner password".to_string(),
        ))?;
    let digest = run_store(state, |store| store.owner_digest())
        .await
        .map_err(WebError::from)
        .map_err(login_failure)?;
    state
        .owner_gate
        .verify(state, Some(password))
        .await
        .map_err(|error| (error.status, error.body.message))?;
    let Some(digest) = digest else {
        return Err((
            StatusCode::FORBIDDEN,
            "no owner password is set; run ck owner set-password on the server host".to_string(),
        ));
    };

    let token = ids::new_token();
    let now = model::now();
    let expires = now + SignedDuration::from_secs(SESSION_HOURS * 60 * 60);
    let token_hash = ids::token_hash(&token);
    run_store(state, move |store| {
        store.create_web_session(&token_hash, &digest, now, expires)
    })
    .await
    .map_err(WebError::from)
    .map_err(login_failure)?;

    let mut response = Redirect::to("/records").into_response();
    let cookie = format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        SESSION_HOURS * 60 * 60
    );
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).expect("a valid cookie header"),
    );

    Ok(response)
}

pub async fn logout(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
) -> Response {
    if let Err(error) = run_store(&state, move |store| {
        store.delete_web_session(&session.token_hash)
    })
    .await
    {
        return WebError::from(error).into_response();
    }

    let mut response = Redirect::to("/login").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("ck_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"),
    );

    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_value_is_found_among_several_cookies() {
        assert_eq!(
            cookie_value("a=1; ck_session=abc; b=2", "ck_session").as_deref(),
            Some("abc")
        );
        assert_eq!(
            cookie_value("  ck_session = spaced  ", "ck_session").as_deref(),
            Some("spaced")
        );
        assert_eq!(cookie_value("a=1; b=2", "ck_session"), None);
        assert_eq!(cookie_value("", "ck_session"), None);
    }

    #[test]
    fn origin_must_name_the_host() {
        assert!(origin_allowed(Some("http://h:1"), Some("h:1")));
        assert!(origin_allowed(Some("http://h:1"), Some("H:1")));
        assert!(origin_allowed(None, Some("h:1")));
        assert!(!origin_allowed(Some("http://evil.example"), Some("h:1")));
        assert!(!origin_allowed(Some("null"), Some("h:1")));
        assert!(!origin_allowed(Some("h:1"), Some("h:1")));
        assert!(!origin_allowed(Some("http://h:1"), None));
        assert!(!origin_allowed(Some("http://"), Some("h:1")));
    }

    #[test]
    fn csrf_compare_is_exact() {
        assert!(csrf_matches(Some("abcdef"), "abcdef"));
        assert!(!csrf_matches(Some("abcdeg"), "abcdef"));
        assert!(!csrf_matches(Some("abcde"), "abcdef"));
        assert!(!csrf_matches(None, "abcdef"));
    }

    #[test]
    fn csrf_token_is_derived_from_the_session_token() {
        assert_eq!(csrf_token("ck_abc"), ids::token_hash("csrf:ck_abc"));
        assert_eq!(csrf_token("ck_abc").len(), 64);
    }
}
