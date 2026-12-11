mod common;

use ck::api::ProviderOffer;
use ck::config::JobSettings;
use ck::correct::{MarkRequest, Origin};
use ck::model::{
    self, Action, Author, Change, Link, Quote, RecordContent, RecordState, Source, Status,
};
use ck::store::corrections::CorrectionRequest;
use common::web::{Web, db_snapshot, input_value, textarea_value};
use common::{OWNER_PASSWORD, TestServer};
use regex::Regex;
use serde_json::{Value, json};

const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

fn seed(server: &TestServer, kind: &str, title: &str, body: &str, scope: &str) -> String {
    let content = RecordContent {
        kind: kind.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: scope.to_string(),
        valid_from: None,
        valid_until: None,
    };

    server
        .store()
        .create_record(
            RecordState::new_from_client(content, "seed", model::now()),
            &Change {
                action: Action::Add,
                device: Some("seed".to_string()),
                restored_from: None,
            },
        )
        .unwrap()
        .id
}

fn archive(server: &TestServer, id: &str) {
    let mut store = server.store();
    let head = store.get_record(id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.status = Status::Archived;
    store
        .write_version(
            id,
            head.version,
            state,
            &Change {
                action: Action::Edit,
                device: Some("seed".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
}

fn seed_state(server: &TestServer) -> (String, i64) {
    let id = seed(server, "fact", "Seeded record", "one\ntwo", "global");
    let mut store = server.store();
    let head = store.get_record(&id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.body = "one\nTWO".to_string();
    store
        .write_version(
            &id,
            1,
            state,
            &Change {
                action: Action::Edit,
                device: Some("seed".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
    let head = store.get_record(&id).unwrap().unwrap();
    let job = store
        .enqueue_correction(
            &CorrectionRequest {
                record: id.clone(),
                base_version: head.version,
                base_fingerprint: None,
                marks: MarkRequest::Lines {
                    title: false,
                    lines: vec![1],
                },
                note: "seeded failure".to_string(),
                origin: Origin::Owner,
            },
            model::now(),
        )
        .unwrap();
    let step = store
        .claim_step(
            "seed-worker",
            &[ProviderOffer {
                name: "fake".to_string(),
                max_input_chars: 150_000,
            }],
            &JobSettings::default(),
            model::now(),
        )
        .unwrap()
        .unwrap();
    store
        .fail_step(
            job.id,
            &step.lease,
            "seeded failure",
            &JobSettings::default(),
            model::now(),
        )
        .unwrap();

    (id, job.id)
}

fn session_count(server: &TestServer) -> i64 {
    rusqlite::Connection::open(server.db_path())
        .unwrap()
        .query_row("SELECT COUNT(*) FROM web_sessions", [], |row| row.get(0))
        .unwrap()
}

struct Protected {
    method: &'static str,
    path: String,
    fields: Vec<(&'static str, String)>,
}

fn protected_routes(id: &str, job: i64) -> Vec<Protected> {
    vec![
        Protected {
            method: "GET",
            path: "/".to_string(),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: "/records".to_string(),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: "/docs".to_string(),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: "/docs/global".to_string(),
            fields: Vec::new(),
        },
        Protected {
            method: "POST",
            path: "/logout".to_string(),
            fields: Vec::new(),
        },
        Protected {
            method: "POST",
            path: format!("/records/{id}/edit"),
            fields: Vec::new(),
        },
        Protected {
            method: "POST",
            path: format!("/records/{id}/confirm"),
            fields: Vec::new(),
        },
        Protected {
            method: "POST",
            path: format!("/records/{id}/restore"),
            fields: Vec::new(),
        },
        Protected {
            method: "POST",
            path: format!("/records/{id}/corrections"),
            fields: Vec::new(),
        },
        Protected {
            method: "POST",
            path: format!("/records/{id}/jobs/{job}/retry"),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: format!("/records/{id}"),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: format!("/records/{id}?version=1"),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: format!("/records/{id}/diff?from=1&to=2"),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: format!("/records/{id}/edit"),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: "/consolidation".to_string(),
            fields: Vec::new(),
        },
        Protected {
            method: "GET",
            path: "/consolidation/1".to_string(),
            fields: Vec::new(),
        },
        Protected {
            method: "POST",
            path: "/consolidation/1/revert".to_string(),
            fields: Vec::new(),
        },
        Protected {
            method: "POST",
            path: "/consolidation/1/changes/1/revert".to_string(),
            fields: Vec::new(),
        },
    ]
}

fn post_fields<'a>(fields: &'a [(&'a str, String)], csrf: &'a str) -> Vec<(&'a str, &'a str)> {
    let mut pairs: Vec<(&str, &str)> = fields
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    pairs.push(("csrf", csrf));

    pairs
}

fn assert_security_headers(response: &common::web::WebResponse) {
    assert_eq!(
        response.header("content-security-policy"),
        Some(CSP),
        "{}",
        response.body
    );
    assert!(!CSP.contains("script-src"));
    assert_eq!(response.header("x-frame-options"), Some("DENY"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.header("referrer-policy"), Some("same-origin"));
    assert_eq!(response.header("cache-control"), Some("no-store"));
}

fn url_with(pairs: &[(&str, &str)]) -> String {
    format!("/records?{}", serde_urlencoded::to_string(pairs).unwrap())
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let from = text
        .find(start)
        .unwrap_or_else(|| panic!("no {start:?} in {text}"))
        + start.len();
    let to = text[from..]
        .find(end)
        .unwrap_or_else(|| panic!("no {end:?} after {start:?} in {text}"))
        + from;

    &text[from..to]
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[test]
fn every_web_route_requires_a_session_and_changes_nothing() {
    let server = TestServer::start();
    let (id, job) = seed_state(&server);
    let mut other = Web::new(server.url());
    assert_eq!(other.login(OWNER_PASSWORD).status, 303);
    let csrf = other.csrf("/records");
    let before = db_snapshot(server.db_path());

    for route in protected_routes(&id, job) {
        let anonymous = Web::new(server.url());
        let bogus = Web::new(server.url()).with_cookie("bogus");
        let device = Web::new(server.url())
            .with_header("Authorization", &format!("Bearer {}", server.token()));
        for web in [&anonymous, &bogus, &device] {
            let response = if route.method == "GET" {
                web.get(&route.path)
            } else {
                web.post(&route.path, &post_fields(&route.fields, &csrf))
            };
            if route.method == "GET" {
                assert_eq!(response.status, 303, "{}", route.path);
                assert_eq!(
                    response.location.as_deref(),
                    Some("/login"),
                    "{}",
                    route.path
                );
            } else {
                assert_eq!(response.status, 401, "{}", route.path);
                assert!(response.body.contains("log in first"), "{}", route.path);
            }
        }
    }

    assert_eq!(db_snapshot(server.db_path()), before);
}

#[test]
fn login_sets_a_strict_http_only_session_cookie() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());

    let response = web.login(OWNER_PASSWORD);

    assert_eq!(response.status, 303);
    assert_eq!(response.location.as_deref(), Some("/records"));
    let cookie = response.set_cookies.first().expect("a session cookie");
    assert!(cookie.starts_with("ck_session="), "{cookie}");
    for attribute in ["Path=/", "HttpOnly", "SameSite=Strict", "Max-Age=43200"] {
        assert!(cookie.contains(attribute), "{cookie}");
    }
    assert!(!cookie.contains("Domain"), "{cookie}");
    assert_eq!(web.get("/records").status, 200);
}

#[test]
fn wrong_password_is_refused_and_sets_no_cookie() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());

    let response = web.login("definitely wrong");

    assert_eq!(response.status, 403);
    assert!(response.set_cookies.is_empty());
    assert!(web.cookie().is_none());
    assert_eq!(session_count(&server), 0);
}

#[test]
fn login_shares_the_owner_throttle_with_the_api() {
    let server = TestServer::start();
    let id = seed(&server, "fact", "Title", "body", "global");
    let mut web = Web::new(server.url());
    for _ in 0..4 {
        assert_eq!(web.login("wrong").status, 403);
    }

    let response = web.login(OWNER_PASSWORD);
    assert_eq!(response.status, 429);
    assert!(response.set_cookies.is_empty());

    let (status, body) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/confirm"),
        Some(server.token()),
        Some(serde_json::json!({
            "base_version": 1,
            "note": null,
            "owner_password": OWNER_PASSWORD,
        })),
    );
    assert_eq!(status, 429, "{body}");
}

#[test]
fn login_without_an_owner_password_explains_how_to_set_one() {
    let server = TestServer::start_without_owner_password();
    let web = Web::new(server.url());

    let response = web.post("/login", &[("password", "anything")]);

    assert_eq!(response.status, 403);
    assert!(
        response.body.contains("ck owner set-password"),
        "{}",
        response.body
    );
}

#[test]
fn post_without_a_valid_csrf_token_is_refused() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let csrf = web.csrf("/records");
    let mut second = Web::new(server.url());
    assert_eq!(second.login(OWNER_PASSWORD).status, 303);
    let other_csrf = second.csrf("/records");
    let before = db_snapshot(server.db_path());

    let no_csrf = web.post("/logout", &[]);
    assert_eq!(no_csrf.status, 403);
    let wrong = web.post("/logout", &[("csrf", &"0".repeat(64))]);
    assert_eq!(wrong.status, 403);
    let another = web.post("/logout", &[("csrf", &other_csrf)]);
    assert_eq!(another.status, 403);
    assert!(
        another.body.contains("the form expired"),
        "{}",
        another.body
    );

    assert_eq!(web.get("/records").status, 200);
    assert_eq!(db_snapshot(server.db_path()), before);
    assert_eq!(csrf.len(), 64);
}

#[test]
fn post_from_another_origin_is_refused() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let csrf = web.csrf("/records");

    let evil = web
        .with_origin("http://evil.example")
        .post("/logout", &[("csrf", &csrf)]);
    assert_eq!(evil.status, 403);
    assert!(evil.body.contains("another site"), "{}", evil.body);

    let own = web
        .with_origin(server.url())
        .post("/logout", &[("csrf", &csrf)]);
    assert_eq!(own.status, 303);
    assert_eq!(own.location.as_deref(), Some("/login"));
}

#[test]
fn logout_ends_the_session() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let csrf = web.csrf("/records");

    let response = web.post("/logout", &[("csrf", &csrf)]);

    assert_eq!(response.status, 303);
    assert_eq!(response.location.as_deref(), Some("/login"));
    assert!(
        response
            .set_cookies
            .iter()
            .any(|cookie| cookie.contains("ck_session=;") && cookie.contains("Max-Age=0")),
        "{:?}",
        response.set_cookies
    );
    let after = web.get("/records");
    assert_eq!(after.status, 303);
    assert_eq!(after.location.as_deref(), Some("/login"));
    assert_eq!(session_count(&server), 0);
}

#[test]
fn owner_password_change_ends_web_sessions() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let hash = ck::owner::hash_password("a different owner password").unwrap();
    server.store().set_owner_password_hash(&hash).unwrap();

    let response = web.get("/records");

    assert_eq!(response.status, 303);
    assert_eq!(response.location.as_deref(), Some("/login"));
}

#[test]
fn session_cookie_does_not_open_the_api() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let response = web.get("/api/v1/status");

    assert_eq!(response.status, 401);
}

#[test]
fn unknown_paths_return_nothing() {
    let server = TestServer::start();
    let id = seed(&server, "fact", "Private title", "private body", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let before = db_snapshot(server.db_path());

    let anonymous = Web::new(server.url());
    let get = anonymous.get("/nope");
    assert_eq!(get.status, 303);
    assert_eq!(get.location.as_deref(), Some("/login"));
    let api_get = anonymous
        .with_header("Authorization", &format!("Bearer {}", server.token()))
        .get("/api/v1/nope");
    assert_eq!(api_get.status, 303);
    assert_eq!(api_get.location.as_deref(), Some("/login"));
    let post = anonymous.post("/nope", &[]);
    assert_eq!(post.status, 401);

    let with_session = web.get("/nope");
    assert_eq!(with_session.status, 404);
    assert!(
        !with_session.body.contains("Private title"),
        "{}",
        with_session.body
    );
    assert!(!with_session.body.contains(&id), "{}", with_session.body);

    assert_eq!(db_snapshot(server.db_path()), before);
}
#[test]
fn every_page_is_self_contained() {
    let server = TestServer::start();
    let hostile = "<script>alert(1)</script>";
    let id = create(&server, "fact", "Title", "one\ntwo", "global");
    edit_body(&server, &id, "one\nTWO", None);
    let run = start_web_run(&server);
    seed_web_run(&server, hostile, "one", 1, run);
    let mut web = Web::new(server.url());
    let login = web.get("/login");
    assert_eq!(login.status, 200);
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let failed_login = Web::new(server.url()).post("/login", &[("password", "wrong password")]);
    assert_eq!(failed_login.status, 403);
    let edit_page = web.get(&format!("/records/{id}/edit"));
    let mut pairs = edit_pairs(&edit_page, Some("typed body"));
    for (name, value) in &mut pairs {
        if *name == "scope" {
            *value = "not a repo".to_string();
        }
    }
    let redisplay = post_pairs(&web, &format!("/records/{id}/edit"), &pairs);
    assert_eq!(redisplay.status, 400);

    let redirect = web.get("/");
    assert_eq!(redirect.status, 303);
    assert_security_headers(&redirect);

    let pages = [
        login,
        failed_login,
        web.get("/records"),
        web.get("/records?q=deploy&all_repos=true"),
        web.get(&format!("/records/{id}")),
        web.get(&format!("/records/{id}?version=1")),
        web.get(&format!("/records/{id}/diff?from=1&to=2")),
        edit_page,
        redisplay,
        web.get("/consolidation"),
        web.get(&format!("/consolidation/{run}")),
        web.get("/records?status=bogus"),
        web.get("/docs"),
        web.get("/docs/global"),
        web.get("/docs/global?with=archived"),
    ];
    for page in &pages {
        assert_security_headers(page);
        let lowered = page.body.to_lowercase();
        assert!(!lowered.contains("<script"), "{}", page.body);
        for forbidden in [
            "<link",
            " src=",
            " style=\"",
            "href=\"http",
            "@import",
            "url(",
        ] {
            assert!(
                !page.body.contains(forbidden),
                "{forbidden:?}: {}",
                page.body
            );
        }
        assert_eq!(page.body.matches("<style>").count(), 1, "{}", page.body);
    }
}

#[test]
fn content_pages_mark_their_section_in_the_top_bar() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "one\ntwo", "global");
    edit_body(&server, &id, "one\nTWO", None);
    let run = start_web_run(&server);
    seed_web_run(&server, "Run change", "one", 1, run);
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let edit_page = web.get(&format!("/records/{id}/edit"));

    let mut invalid = edit_pairs(&edit_page, Some("body"));
    for (name, value) in &mut invalid {
        if *name == "scope" {
            *value = "not a repo".to_string();
        }
    }
    let invalid_page = post_pairs(&web, &format!("/records/{id}/edit"), &invalid);
    assert_eq!(invalid_page.status, 400);

    let stale = edit_pairs(&edit_page, Some("stale body"));
    edit_body(&server, &id, "changed", None);
    let stale_page = post_pairs(&web, &format!("/records/{id}/edit"), &stale);
    assert_eq!(stale_page.status, 409);

    let records_nav = r#"<nav><a href="/records" aria-current="page">Records</a><a href="/docs">Docs</a><a href="/consolidation">Consolidation</a></nav>"#;
    for page in [
        web.get("/records"),
        web.get("/records?q=Title&all_repos=true"),
        web.get(&format!("/records/{id}")),
        web.get(&format!("/records/{id}?version=1")),
        web.get(&format!("/records/{id}/diff?from=1&to=2")),
        edit_page,
        invalid_page,
        stale_page,
    ] {
        assert!(page.body.contains(records_nav), "{}", page.body);
        assert_eq!(
            page.body.matches("aria-current=").count(),
            1,
            "{}",
            page.body
        );
        assert!(page.body.contains(r#"action="/logout""#), "{}", page.body);
    }

    let consolidation_nav = r#"<nav><a href="/records">Records</a><a href="/docs">Docs</a><a href="/consolidation" aria-current="page">Consolidation</a></nav>"#;
    for page in [
        web.get("/consolidation"),
        web.get(&format!("/consolidation/{run}")),
    ] {
        assert!(page.body.contains(consolidation_nav), "{}", page.body);
        assert_eq!(
            page.body.matches("aria-current=").count(),
            1,
            "{}",
            page.body
        );
        assert!(page.body.contains(r#"action="/logout""#), "{}", page.body);
    }
}

#[test]
fn detail_pages_link_back_to_their_list() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "one\ntwo", "global");
    edit_body(&server, &id, "one\nTWO", None);
    let run = start_web_run(&server);
    seed_web_run(&server, "Run change", "one", 1, run);
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let edit_page = web.get(&format!("/records/{id}/edit"));

    let mut invalid = edit_pairs(&edit_page, Some("body"));
    for (name, value) in &mut invalid {
        if *name == "scope" {
            *value = "not a repo".to_string();
        }
    }
    let invalid_page = post_pairs(&web, &format!("/records/{id}/edit"), &invalid);
    assert_eq!(invalid_page.status, 400);
    let stale = edit_pairs(&edit_page, Some("stale body"));
    edit_body(&server, &id, "changed", None);
    let stale_page = post_pairs(&web, &format!("/records/{id}/edit"), &stale);
    assert_eq!(stale_page.status, 409);

    let records_crumb =
        r#"<nav class="crumbs" aria-label="Breadcrumb"><a href="/records">Records</a> / "#;
    let crumb_link = format!("/records/{id}");
    assert!(
        edit_page.body.contains(&format!(
            "<nav class=\"crumbs\" aria-label=\"Breadcrumb\"><a href=\"/records\">Records</a> / <a href=\"{crumb_link}\"><code>{id}</code></a> / edit</nav>"
        )),
        "{}",
        edit_page.body
    );
    for page in [
        web.get(&format!("/records/{id}")),
        web.get(&format!("/records/{id}?version=1")),
        web.get(&format!("/records/{id}/diff?from=1&to=2")),
        edit_page,
        invalid_page,
        stale_page,
    ] {
        assert!(page.body.contains(records_crumb), "{}", page.body);
    }
    let diff = web.get(&format!("/records/{id}/diff?from=1&to=2"));
    assert!(
        diff.body.contains(&format!(
            "<nav class=\"crumbs\" aria-label=\"Breadcrumb\"><a href=\"/records\">Records</a> / <a href=\"{crumb_link}\"><code>{id}</code></a> / diff</nav>"
        )),
        "{}",
        diff.body
    );

    let run_page = web.get(&format!("/consolidation/{run}"));
    assert!(
        run_page.body.contains(&format!(
            "<nav class=\"crumbs\" aria-label=\"Breadcrumb\"><a href=\"/consolidation\">Consolidation</a> / run {run}</nav>"
        )),
        "{}",
        run_page.body
    );

    for page in [
        web.get("/records"),
        web.get("/records?q=Title&all_repos=true"),
        web.get("/consolidation"),
    ] {
        assert!(!page.body.contains("class=\"crumbs\""), "{}", page.body);
    }
}

#[test]
fn login_and_error_pages_have_no_top_bar() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());

    let login = web.get("/login");
    assert_eq!(login.status, 200);
    let failed = Web::new(server.url()).post("/login", &[("password", "wrong password")]);
    assert_eq!(failed.status, 403);
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let error = web.get("/records?status=bogus");
    assert_eq!(error.status, 400);

    for page in [login, failed, error] {
        assert!(!page.body.contains("<header"), "{}", page.body);
        assert!(!page.body.contains("aria-current="), "{}", page.body);
        assert!(!page.body.contains(r#"action="/logout""#), "{}", page.body);
    }
}

#[test]
fn records_toolbar_holds_the_two_sibling_get_forms() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let page = web.get("/records?scope=github.com/a/b");
    assert_eq!(page.status, 200);
    let toolbar = between(&page.body, "<div class=\"toolbar\">", "</div>");
    assert_eq!(
        toolbar
            .matches("<form method=\"get\" action=\"/records\"")
            .count(),
        2,
        "{toolbar}"
    );

    let first_start = toolbar.find("<form").unwrap();
    let first_end = toolbar[first_start..].find("</form>").unwrap() + first_start;
    let first = &toolbar[first_start..first_end];
    assert_eq!(first.matches("<form").count(), 1, "{first}");
    for needed in [
        "name=\"q\"",
        "name=\"all_repos\"",
        "name=\"history\"",
        "<input type=\"hidden\" name=\"scope\" value=\"github.com/a/b\">",
        ">Search</button>",
    ] {
        assert!(first.contains(needed), "missing {needed:?} in {first}");
    }
    assert!(!first.contains("name=\"kind\""), "{first}");
    assert!(!first.contains("name=\"status\""), "{first}");

    let rest = &toolbar[first_end + "</form>".len()..];
    let second_start = rest.find("<form").unwrap();
    let second_end = rest[second_start..].find("</form>").unwrap() + second_start;
    let second = &rest[second_start..second_end];
    for needed in [
        "<select name=\"scope\">",
        "<select name=\"kind\">",
        "<select name=\"status\">",
        ">Filter</button>",
    ] {
        assert!(second.contains(needed), "missing {needed:?} in {second}");
    }
    assert!(!second.contains("name=\"q\""), "{second}");
}

#[test]
fn list_rows_link_titles_and_keep_the_full_text_in_title() {
    let server = TestServer::start();
    let tail = "a".repeat(150);
    let title = format!("Deploy \"blue\" <green> & co — {tail}");
    let id = create(
        &server,
        "fact",
        &title,
        "deploy \"quoted\" <b> text\nsecond line",
        "global",
    );
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let escaped_title = escaped(&title);
    let title_cell =
        format!("<td title=\"{escaped_title}\"><a href=\"/records/{id}\">{escaped_title}</a></td>");

    let browse = web.get("/records");
    assert_eq!(browse.status, 200);
    assert!(browse.body.contains(&title_cell), "{}", browse.body);
    assert_eq!(
        browse
            .body
            .matches(&format!("href=\"/records/{id}\""))
            .count(),
        2,
        "{}",
        browse.body
    );
    assert!(!browse.body.contains("<green>"), "{}", browse.body);

    let (status, body) = server.api(
        "GET",
        "/api/v1/search?q=deploy&all_repos=true&limit=50&semantic=true",
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    let snippet = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|hit| hit["id"] == id)
        .unwrap_or_else(|| panic!("no hit for {id} in {body}"))["snippet"]
        .as_str()
        .unwrap()
        .to_string();
    let escaped_snippet = escaped(&snippet);

    let search = web.get("/records?q=deploy&all_repos=true");
    assert_eq!(search.status, 200);
    assert!(search.body.contains(&title_cell), "{}", search.body);
    assert!(
        search.body.contains(&format!(
            "<td title=\"{escaped_snippet}\">{escaped_snippet}</td>"
        )),
        "{}",
        search.body
    );
    assert!(!search.body.contains("<green>"), "{}", search.body);
}

#[test]
fn list_shows_how_many_rows_and_which_page() {
    let server = TestServer::start();
    for title in ["Deploy A", "Deploy B", "Deploy C"] {
        create(&server, "fact", title, "deploy notes", "global");
    }
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let first = web.get("/records");
    assert_eq!(first.status, 200);
    assert!(
        first
            .body
            .contains("<span class=\"count\">3 records · page 1</span>"),
        "{}",
        first.body
    );

    let second = web.get("/records?page=2");
    assert_eq!(second.status, 200);
    assert!(
        second.body.contains("0 records · page 2"),
        "{}",
        second.body
    );
    assert!(second.body.contains(">Previous</a>"), "{}", second.body);

    let (status, body) = server.api(
        "GET",
        "/api/v1/search?q=deploy&all_repos=true&limit=50&semantic=true",
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    let count = response["results"].as_array().unwrap().len();
    let search = web.get("/records?q=deploy&all_repos=true");
    assert!(
        search
            .body
            .contains(&format!("<span class=\"count\">{count} results</span>")),
        "{}",
        search.body
    );
    assert!(!search.body.contains("class=\"pager\""), "{}", search.body);
}

#[test]
fn record_page_groups_details_actions_and_marks_lines_in_the_body() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "alpha\nbeta", "global");
    edit_body(&server, &id, "alpha\nBETA", None);
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let page = web.get(&format!("/records/{id}"));
    assert_eq!(page.status, 200);
    assert_eq!(
        page.body.matches("<td class=\"pre\">alpha</td>").count(),
        1,
        "{}",
        page.body
    );
    let form_start = page
        .body
        .find(&format!("action=\"/records/{id}/corrections\""))
        .expect("a correction form");
    let form_end = page.body[form_start..].find("</form>").unwrap() + form_start;
    let form = &page.body[form_start..form_end];
    assert!(form.contains("<td class=\"pre\">alpha</td>"), "{form}");
    assert!(form.contains("name=\"line\" value=\"2\""), "{form}");

    assert!(page.body.contains("<dl class=\"kv\">"), "{}", page.body);
    for dt in [
        "<dt>Version</dt>",
        "<dt>Status</dt>",
        "<dt>Kind</dt>",
        "<dt>Scope</dt>",
        "<dt>Last change</dt>",
    ] {
        assert!(page.body.contains(dt), "missing {dt}: {}", page.body);
    }

    let aside = page.body.find("<aside>").expect("an aside");
    let edit_at = page
        .body
        .find(&format!("href=\"/records/{id}/edit\""))
        .expect("an edit link");
    let confirm_at = page
        .body
        .find(&format!("action=\"/records/{id}/confirm\""))
        .expect("a confirm form");
    assert!(edit_at > aside, "the edit link is not after the aside");
    assert!(
        confirm_at > aside,
        "the confirm form is not after the aside"
    );

    let old = web.get(&format!("/records/{id}?version=1"));
    assert_eq!(old.status, 200);
    assert_eq!(
        old.body.matches("<td class=\"pre\">alpha</td>").count(),
        1,
        "{}",
        old.body
    );
    assert!(!old.body.contains("name=\"line\""), "{}", old.body);
    assert!(!old.body.contains("/confirm\""), "{}", old.body);
    assert!(!old.body.contains("/corrections\""), "{}", old.body);
    assert!(old.body.contains("/restore\""), "{}", old.body);
}

#[test]
fn body_whitespace_survives_in_record_conflict_and_diff_views() {
    let server = TestServer::start();
    let body = "Steps:\n    indented  twice\n\n\tTabbed";
    let cells = [
        "<td class=\"pre\">    indented  twice</td>",
        "<td class=\"pre\"></td>",
        "<td class=\"pre\">\tTabbed</td>",
    ];
    let id = create(&server, "fact", "Whitespace", body, "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let page = web.get(&format!("/records/{id}"));
    for cell in cells {
        assert!(page.body.contains(cell), "missing {cell:?}: {}", page.body);
    }

    let first = create(&server, "fact", "Whitespace first", "first", "global");
    let second = create(&server, "fact", "Whitespace second", body, "global");
    let mut store = server.store();
    let head = store.get_record(&second).unwrap().unwrap();
    let mut state = head.state.clone();
    state.status = Status::Conflict;
    store
        .write_version(&second, head.version, state, &edit_change(Action::Edit))
        .unwrap();
    let head = store.get_record(&first).unwrap().unwrap();
    let mut state = head.state.clone();
    state.status = Status::Conflict;
    state.links.push(Link {
        link_type: ck::model::CONFLICTS_WITH.to_string(),
        target: second.clone(),
    });
    store
        .write_version(&first, head.version, state, &edit_change(Action::Edit))
        .unwrap();

    let conflict = web.get(&format!("/records/{first}"));
    let conflict_panel = &conflict.body[conflict.body.find("id=\"conflict\"").unwrap()..];
    assert!(
        conflict_panel.contains("Whitespace second"),
        "the other side's title is not in the panel: {}",
        conflict.body
    );
    assert!(
        conflict_panel.contains(&second),
        "the other side's id is not in the panel: {}",
        conflict.body
    );
    for cell in cells {
        assert!(
            conflict_panel.contains(cell),
            "missing {cell:?} in the conflict panel: {}",
            conflict.body
        );
    }

    let diff_id = create(&server, "fact", "Whitespace diff", body, "global");
    edit_body(&server, &diff_id, &format!("{body}\nappended line"), None);
    let diff = web.get(&format!("/records/{diff_id}/diff?from=1&to=2"));
    for cell in cells {
        assert!(diff.body.contains(cell), "missing {cell:?}: {}", diff.body);
    }
    assert!(
        diff.body.contains("<ins>appended line</ins>"),
        "{}",
        diff.body
    );
}

fn form_with_action<'a>(page: &'a str, action: &str) -> &'a str {
    let at = page
        .find(&format!("action=\"{action}\""))
        .unwrap_or_else(|| panic!("no form with action {action}: {page}"));
    let start = page[..at].rfind("<form").unwrap();
    let end = page[at..].find("</form>").unwrap() + at;
    let form = &page[start..end];
    assert_eq!(form.matches("<form").count(), 1, "{form}");

    form
}

#[test]
fn each_action_form_owns_its_hidden_fields() {
    let server = TestServer::start();
    let (id, job) = seed_state(&server);
    let run = start_web_run(&server);
    seed_web_run(&server, "Run change", "one", 1, run);
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let head = server.store().get_record(&id).unwrap().unwrap();
    let head_fingerprint = ck::correct::state_fingerprint(&head.state);

    let page = web.get(&format!("/records/{id}"));
    assert_eq!(page.status, 200);
    let csrf = input_value(&page.body, "csrf");
    let correction = form_with_action(&page.body, &format!("/records/{id}/corrections"));
    assert_eq!(input_value(correction, "csrf"), csrf);
    assert_eq!(input_value(correction, "base_version"), "2");
    assert_eq!(
        input_value(correction, "base_fingerprint"),
        head_fingerprint
    );
    assert!(
        correction.contains("name=\"line\" value=\"1\""),
        "{correction}"
    );
    assert!(
        correction.contains("name=\"line\" value=\"2\""),
        "{correction}"
    );
    assert!(
        correction.contains("name=\"title\" value=\"1\""),
        "{correction}"
    );
    assert!(
        correction.contains("<textarea name=\"note\""),
        "{correction}"
    );
    assert!(
        correction.contains(">Mark inaccurate</button>"),
        "{correction}"
    );

    let confirm = form_with_action(&page.body, &format!("/records/{id}/confirm"));
    assert_eq!(input_value(confirm, "csrf"), csrf);
    assert_eq!(input_value(confirm, "base_version"), "2");
    assert_eq!(input_value(confirm, "base_fingerprint"), head_fingerprint);
    assert!(confirm.contains("<textarea name=\"note\""), "{confirm}");
    assert!(!confirm.contains("name=\"line\""), "{confirm}");

    let retry = form_with_action(&page.body, &format!("/records/{id}/jobs/{job}/retry"));
    assert_eq!(input_value(retry, "csrf"), csrf);
    assert!(!retry.contains("name=\"base_version\""), "{retry}");

    let picker = form_with_action(&page.body, &format!("/records/{id}/diff"));
    assert!(picker.contains("method=\"get\""), "{picker}");
    assert!(picker.contains("<select name=\"from\">"), "{picker}");
    assert!(picker.contains("<select name=\"to\">"), "{picker}");
    assert!(!picker.contains("csrf"), "{picker}");

    let old = web.get(&format!("/records/{id}?version=1"));
    let restore = form_with_action(&old.body, &format!("/records/{id}/restore"));
    assert_eq!(input_value(restore, "csrf"), csrf);
    assert_eq!(input_value(restore, "base_version"), "2");
    assert_eq!(input_value(restore, "base_fingerprint"), head_fingerprint);
    assert_eq!(input_value(restore, "version"), "1");
    let old_fingerprint = input_value(restore, "version_fingerprint");
    assert!(!old_fingerprint.is_empty() && old_fingerprint != head_fingerprint);

    let edit_page = web.get(&format!("/records/{id}/edit"));
    let edit = form_with_action(&edit_page.body, &format!("/records/{id}/edit"));
    assert_eq!(input_value(edit, "csrf"), csrf);
    assert_eq!(input_value(edit, "base_version"), "2");
    assert_eq!(input_value(edit, "base_fingerprint"), head_fingerprint);
    for name in ["kind", "title", "scope", "valid_from", "valid_until"] {
        assert!(edit.contains(&format!("name=\"{name}\"")), "{name}: {edit}");
    }
    assert!(edit.contains("<textarea name=\"body\""), "{edit}");

    let report = web.get(&format!("/consolidation/{run}"));
    let change = form_with_action(
        &report.body,
        &format!("/consolidation/{run}/changes/1/revert"),
    );
    assert_eq!(input_value(change, "csrf"), csrf);
    let whole = form_with_action(&report.body, &format!("/consolidation/{run}/revert"));
    assert_eq!(input_value(whole, "csrf"), csrf);
    assert!(
        report.body.find(whole).unwrap() < report.body.find(change).unwrap(),
        "the whole-run revert sits in the Changes head, before the table"
    );
}

#[test]
fn other_pages_use_panels() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "one\ntwo", "global");
    edit_body(&server, &id, "one\nTWO", None);
    let run = start_web_run(&server);
    seed_web_run(&server, "Run change", "one", 1, run);
    let mut web = Web::new(server.url());

    let login = web.get("/login");
    assert!(
        login.body.contains("<section class=\"panel login\">"),
        "{}",
        login.body
    );
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let error = web.get("/records?status=bogus");
    assert_eq!(error.status, 400);
    assert!(
        error.body.contains("<section class=\"panel\">"),
        "{}",
        error.body
    );

    let diff = web.get(&format!("/records/{id}/diff?from=1&to=2"));
    assert!(
        diff.body.contains("<section class=\"panel\">"),
        "{}",
        diff.body
    );

    let index = web.get("/consolidation");
    assert!(
        index.body.contains("<section class=\"panel\">"),
        "{}",
        index.body
    );

    let run_page = web.get(&format!("/consolidation/{run}"));
    assert!(
        run_page.body.contains("<section class=\"panel\">"),
        "{}",
        run_page.body
    );

    let edit = web.get(&format!("/records/{id}/edit"));
    assert!(edit.body.contains("class=\"fields\""), "{}", edit.body);

    let changes_at = run_page
        .body
        .find("<div class=\"head\"><h2>Changes</h2>")
        .unwrap_or_else(|| panic!("no Changes head in {}", run_page.body));
    let revert_at = run_page
        .body
        .find(&format!("action=\"/consolidation/{run}/revert\""))
        .unwrap_or_else(|| panic!("no whole-run revert in {}", run_page.body));
    assert!(changes_at < revert_at, "{}", run_page.body);
}

#[test]
fn pages_never_contain_secrets_or_scripts() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());
    let login = web.get("/login");
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let records = web.get("/records");
    let session = web.cookie().unwrap().to_string();

    for page in [&login, &records] {
        let lowered = page.body.to_lowercase();
        assert!(!lowered.contains("<script"), "{}", page.body);
        assert!(!page.body.contains(server.token()), "device token leaked");
        assert!(!page.body.contains(&session), "session token leaked");
        assert!(!page.body.contains("$argon2id$"), "password hash leaked");
    }
}

#[test]
fn records_list_filters_by_repo_kind_and_status() {
    let server = TestServer::start();
    let repo = seed(&server, "fact", "Repo fact", "body", "github.com/a/b");
    let global = seed(&server, "decision", "Global decision", "body", "global");
    let archived = seed(&server, "fact", "Old archived", "body", "global");
    archive(&server, &archived);
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let default = web.get("/records");
    assert!(default.body.contains(&repo), "{}", default.body);
    assert!(default.body.contains(&global), "{}", default.body);
    assert!(!default.body.contains(&archived), "{}", default.body);

    let by_scope = web.get(&url_with(&[("scope", "github.com/a/b")]));
    assert!(by_scope.body.contains(&repo));
    assert!(!by_scope.body.contains(&global));
    assert!(
        by_scope
            .body
            .contains(r#"<input type="hidden" name="scope" value="github.com/a/b">"#),
        "the search form keeps the chosen repository: {}",
        by_scope.body
    );
    assert!(!default.body.contains(r#"type="hidden" name="scope""#));

    let by_kind = web.get(&url_with(&[("kind", "decision")]));
    assert!(by_kind.body.contains(&global));
    assert!(!by_kind.body.contains(&repo));

    let by_status = web.get(&url_with(&[("status", "archived")]));
    assert!(by_status.body.contains(&archived));
    assert!(!by_status.body.contains(&repo));
}

#[test]
fn list_page_beyond_any_offset_is_refused() {
    let server = TestServer::start();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    // The third fits `usize` but its offset passes `i64::MAX`; the last two overflow.
    for page in [
        "0",
        "x",
        "184467440737095518",
        "9223372036854775809",
        "18446744073709551615",
    ] {
        let response = web.get(&format!("/records?page={page}"));
        assert_eq!(response.status, 400, "page {page}: {}", response.body);
    }
    assert_eq!(web.get("/records?page=2").status, 200);
}

#[test]
fn search_ranks_like_ck_search() {
    let server = TestServer::start();
    seed(
        &server,
        "fact",
        "Deploy policy",
        "deploys run weekly",
        "global",
    );
    seed(
        &server,
        "fact",
        "Release notes",
        "deploy deploy deploy",
        "global",
    );
    seed(
        &server,
        "decision",
        "Deployment window",
        "we deploy on Mondays",
        "github.com/a/b",
    );
    seed(&server, "fact", "Unrelated", "nothing here", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let (status, body) = server.api(
        "GET",
        "/api/v1/search?q=deploy&all_repos=true&limit=50",
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    let api_ids: Vec<String> = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["id"].as_str().unwrap().to_string())
        .collect();
    assert!(!api_ids.is_empty());

    let page = web.get("/records?q=deploy&all_repos=true");
    assert_eq!(page.status, 200);
    let pattern = Regex::new(r#"/records/([0-9a-z]{10})"#).unwrap();
    let mut web_ids: Vec<String> = Vec::new();
    for captures in pattern.captures_iter(&page.body) {
        let id = captures.get(1).unwrap().as_str().to_string();
        if !web_ids.contains(&id) {
            web_ids.push(id);
        }
    }
    assert_eq!(&web_ids[..api_ids.len()], &api_ids[..]);
}

#[test]
fn search_with_a_ready_model_ranks_and_labels_like_ck_search() {
    let server = TestServer::start_with_config(&common::embedding::test_hash_config(&[
        &["deploy", "ship", "release"],
        &["widgets", "gadget"],
    ]));
    common::web::ensure_owner_password(&server);
    seed(
        &server,
        "fact",
        "Widgets deploys run on Mondays",
        "Production deploys happen on Mondays",
        "global",
    );
    seed(&server, "fact", "Ship gadget", "ship the gadget", "global");
    seed(&server, "fact", "Unrelated", "nothing here", "global");
    common::embedding::wait_embedded(&server);
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let (status, body) = server.api(
        "GET",
        "/api/v1/search?q=ship%20gadget&all_repos=true&limit=50&semantic=true",
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(response["fallback"], false);
    let api_hits: Vec<(String, String)> = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| {
            (
                hit["id"].as_str().unwrap().to_string(),
                hit["match"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(
        api_hits.iter().any(|(_, kind)| kind == "semantic"),
        "{body}"
    );

    let page = web.get("/records?q=ship+gadget&all_repos=true");
    assert_eq!(page.status, 200);
    let row = Regex::new(r#"href="/records/([0-9a-z]{10})".*?<td>([a-z]+)</td></tr>"#).unwrap();
    let web_hits: Vec<(String, String)> = row
        .captures_iter(&page.body)
        .map(|captures| (captures[1].to_string(), captures[2].to_string()))
        .collect();
    assert_eq!(web_hits, api_hits, "{}", page.body);
    // A model that answered leaves no keyword-only notice on the page.
    let page = web.get("/records?q=deploy&all_repos=true");
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(!page.body.contains("class=\"notice\""), "{}", page.body);
}

fn content(kind: &str, title: &str, body: &str, scope: &str) -> RecordContent {
    RecordContent {
        kind: kind.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: scope.to_string(),
        valid_from: None,
        valid_until: None,
    }
}

fn add_change() -> Change {
    Change {
        action: Action::Add,
        device: Some("seed".to_string()),
        restored_from: None,
    }
}

fn edit_change(action: Action) -> Change {
    Change {
        action,
        device: Some("seed".to_string()),
        restored_from: None,
    }
}

fn create(server: &TestServer, kind: &str, title: &str, body: &str, scope: &str) -> String {
    let record = server
        .store()
        .create_record(
            RecordState::new_from_client(content(kind, title, body, scope), "seed", model::now()),
            &add_change(),
        )
        .unwrap();

    record.id
}

fn create_state(server: &TestServer, state: RecordState) -> String {
    server
        .store()
        .create_record(state, &add_change())
        .unwrap()
        .id
}

fn edit_body(server: &TestServer, id: &str, body: &str, title: Option<&str>) -> i64 {
    let mut store = server.store();
    let head = store.get_record(id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.body = body.to_string();
    if let Some(title) = title {
        state.content.title = title.to_string();
    }

    store
        .write_version(id, head.version, state, &edit_change(Action::Edit))
        .unwrap()
        .record
        .version
}

#[test]
fn record_page_shows_sources_links_both_ways_and_history() {
    let server = TestServer::start();
    let mut store = server.store();
    let now = model::now();
    let c = store
        .create_record(
            RecordState::new_from_client(
                content("fact", "C title", "c body", "global"),
                "seed",
                now,
            ),
            &add_change(),
        )
        .unwrap();
    let mut a_state =
        RecordState::new_from_client(content("fact", "A title", "a body", "global"), "seed", now);
    a_state.sources = vec![Source::Session {
        harness: "claude".to_string(),
        session: "s1".to_string(),
        quotes: vec![
            Quote {
                author: Author::User,
                at: None,
                text: "user quote".to_string(),
            },
            Quote {
                author: Author::Assistant,
                at: None,
                text: "assistant quote".to_string(),
            },
        ],
        added_at: now,
    }];
    let a = store.create_record(a_state, &add_change()).unwrap();
    let head = store.get_record(&a.id).unwrap().unwrap();
    store
        .write_version(
            &a.id,
            head.version,
            head.state
                .owner_confirm(Some("owner note".to_string()), model::now()),
            &edit_change(Action::Confirm),
        )
        .unwrap();
    let head = store.get_record(&a.id).unwrap().unwrap();
    let mut linked = head.state.clone();
    linked.links.push(Link {
        link_type: "consumes".to_string(),
        target: c.id.clone(),
    });
    store
        .write_version(&a.id, head.version, linked, &edit_change(Action::Edit))
        .unwrap();
    let b = store
        .create_record(
            RecordState::new_from_client(
                content("fact", "B title", "b body", "global"),
                "seed",
                now,
            ),
            &add_change(),
        )
        .unwrap();
    let head_b = store.get_record(&b.id).unwrap().unwrap();
    let mut back_link = head_b.state.clone();
    back_link.links.push(Link {
        link_type: "depends_on".to_string(),
        target: a.id.clone(),
    });
    store
        .write_version(&b.id, head_b.version, back_link, &edit_change(Action::Edit))
        .unwrap();

    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let response = web.get(&format!("/records/{}", a.id));

    assert_eq!(response.status, 200);
    assert!(response.body.contains("user quote"), "{}", response.body);
    assert!(
        response.body.contains("assistant quote"),
        "{}",
        response.body
    );
    assert!(response.body.contains("owner note"), "{}", response.body);
    assert!(response.body.contains("claude/s1"), "{}", response.body);
    let links_out = response.body.find("links-out").unwrap();
    let links_in = response.body.find("links-in").unwrap();
    let c_position = response.body.find(&c.id).unwrap();
    let b_position = response.body.find(&b.id).unwrap();
    assert!(links_out < c_position && c_position < links_in);
    assert!(links_in < b_position);
    assert_eq!(response.body.matches("?version=").count(), 3);
}

#[test]
fn diff_shows_the_changed_lines_between_two_versions() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Old title", "one\ntwo\nthree", "global");
    edit_body(&server, &id, "one\n2\nthree", Some("New title"));
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let response = web.get(&format!("/records/{id}/diff?from=1&to=2"));

    assert_eq!(response.status, 200);
    assert!(
        response.body.contains("<del>two</del>"),
        "{}",
        response.body
    );
    assert!(response.body.contains("<ins>2</ins>"), "{}", response.body);
    assert!(response.body.contains("one"), "{}", response.body);
    assert!(response.body.contains("Old title"), "{}", response.body);
    assert!(response.body.contains("New title"), "{}", response.body);

    let reverse = web.get(&format!("/records/{id}/diff?from=2&to=1"));
    assert_eq!(reverse.status, 200);
    assert!(reverse.body.contains("<del>2</del>"), "{}", reverse.body);
    assert!(reverse.body.contains("<ins>two</ins>"), "{}", reverse.body);
}
#[test]
fn window_and_unverified_status_are_visible() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Windowed", "body", "global");
    let mut store = server.store();
    let head = store.get_record(&id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.valid_from = Some("2026-12-01T00:00:00Z".parse().unwrap());
    state.content.valid_until = Some("2026-12-20T00:00:00Z".parse().unwrap());
    store
        .write_version(&id, head.version, state, &edit_change(Action::Edit))
        .unwrap();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let response = web.get(&format!("/records/{id}"));

    assert_eq!(response.status, 200);
    assert!(response.body.contains("2026-12-01"), "{}", response.body);
    assert!(response.body.contains("2026-12-20"), "{}", response.body);
    assert!(
        response.body.contains("status-unverified"),
        "{}",
        response.body
    );
}

#[test]
fn user_text_is_escaped_everywhere() {
    let server = TestServer::start();
    let hostile = "<script>alert(1)</script>";
    let mut store = server.store();
    let target = store
        .create_record(
            RecordState::new_from_client(
                content("fact", hostile, hostile, "global"),
                "seed",
                model::now(),
            ),
            &add_change(),
        )
        .unwrap();
    let now = model::now();
    let mut state =
        RecordState::new_from_client(content(hostile, hostile, hostile, "global"), "seed", now);
    state.content.aliases = vec![hostile.to_string()];
    state.sources = vec![
        Source::Session {
            harness: "claude".to_string(),
            session: "s1".to_string(),
            quotes: vec![Quote {
                author: Author::User,
                at: None,
                text: hostile.to_string(),
            }],
            added_at: now,
        },
        Source::Owner {
            note: Some(hostile.to_string()),
            added_at: now,
        },
    ];
    state.links.push(Link {
        link_type: "consumes".to_string(),
        target: target.id.clone(),
    });
    let id = create_state(&server, state);
    edit_body(&server, &id, hostile, Some(&format!("{hostile} x")));
    let markup_id = create(
        &server,
        "fact",
        hostile,
        &format!(
            "{hostile}\n\n<img src=x onerror=alert(1)>\n\n[x](javascript:alert(1)) <b onclick=y>"
        ),
        "global",
    );

    let mut store = server.store();
    let head = store.get_record(&id).unwrap().unwrap();
    let job = store
        .enqueue_correction(
            &CorrectionRequest {
                record: id.clone(),
                base_version: head.version,
                base_fingerprint: None,
                marks: MarkRequest::Lines {
                    title: false,
                    lines: vec![1],
                },
                note: hostile.to_string(),
                origin: Origin::Owner,
            },
            model::now(),
        )
        .unwrap();
    let step = store
        .claim_step(
            "seed-worker",
            &[ProviderOffer {
                name: "fake".to_string(),
                max_input_chars: 150_000,
            }],
            &JobSettings::default(),
            model::now(),
        )
        .unwrap()
        .unwrap();
    store
        .fail_step(
            job.id,
            &step.lease,
            hostile,
            &JobSettings::default(),
            model::now(),
        )
        .unwrap();

    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let pages = [
        web.get(&format!("/records/{id}")),
        web.get("/records"),
        web.get(&format!("/records/{id}/diff?from=1&to=2")),
        web.get(&format!("/records/{id}/edit")),
    ];
    for page in &pages {
        assert_eq!(page.status, 200, "{}", page.body);
        assert!(page.body.contains("&lt;script&gt;"), "{}", page.body);
        assert!(
            !page.body.to_lowercase().contains("<script"),
            "{}",
            page.body
        );
    }

    let docs = web.get("/docs/global");
    assert_eq!(docs.status, 200, "{}", docs.body);
    assert!(docs.body.contains(&markup_id), "{}", docs.body);
    assert!(docs.body.contains("&lt;script&gt;"), "{}", docs.body);
    let lowered = docs.body.to_lowercase();
    for live in [
        "<script",
        "<img",
        "<b ",
        "<a href=\"javascript",
        "href=\"javascript",
    ] {
        assert!(!lowered.contains(live), "{live:?}: {}", docs.body);
    }
    assert!(
        docs.body.contains("x (javascript:alert(1))"),
        "{}",
        docs.body
    );
}

#[test]
fn unknown_record_or_version_is_404() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "one\ntwo", "global");
    edit_body(&server, &id, "one\nTWO", None);
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    for path in [
        "/records/notanid".to_string(),
        "/records/0123456789".to_string(),
        format!("/records/{id}?version=9"),
        format!("/records/{id}/diff?from=1&to=9"),
    ] {
        let response = web.get(&path);
        assert_eq!(response.status, 404, "{path}: {}", response.body);
    }
}

fn api_record(server: &TestServer, id: &str) -> Value {
    let (status, body) = server.api(
        "GET",
        &format!("/api/v1/records/{id}"),
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn post_pairs(web: &Web, path: &str, pairs: &[(&'static str, String)]) -> common::web::WebResponse {
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();

    web.post(path, &refs)
}

fn edit_pairs(page: &common::web::WebResponse, body: Option<&str>) -> Vec<(&'static str, String)> {
    vec![
        ("kind", input_value(&page.body, "kind")),
        ("title", input_value(&page.body, "title")),
        ("scope", input_value(&page.body, "scope")),
        ("aliases", textarea_value(&page.body, "aliases")),
        ("valid_from", input_value(&page.body, "valid_from")),
        ("valid_until", input_value(&page.body, "valid_until")),
        (
            "body",
            body.map(str::to_string)
                .unwrap_or_else(|| textarea_value(&page.body, "body")),
        ),
        ("base_version", input_value(&page.body, "base_version")),
        (
            "base_fingerprint",
            input_value(&page.body, "base_fingerprint"),
        ),
        ("csrf", input_value(&page.body, "csrf")),
    ]
}

fn confirm_pairs(page: &common::web::WebResponse, note: &str) -> Vec<(&'static str, String)> {
    vec![
        ("note", note.to_string()),
        ("base_version", input_value(&page.body, "base_version")),
        (
            "base_fingerprint",
            input_value(&page.body, "base_fingerprint"),
        ),
        ("csrf", input_value(&page.body, "csrf")),
    ]
}

fn restore_pairs(page: &common::web::WebResponse) -> Vec<(&'static str, String)> {
    vec![
        ("version", input_value(&page.body, "version")),
        (
            "version_fingerprint",
            input_value(&page.body, "version_fingerprint"),
        ),
        ("base_version", input_value(&page.body, "base_version")),
        (
            "base_fingerprint",
            input_value(&page.body, "base_fingerprint"),
        ),
        ("csrf", input_value(&page.body, "csrf")),
    ]
}

fn replace_bodies(server: &TestServer, id: &str, bodies: &[&str]) {
    let mut store = server.store();
    let mut history = store.record_history(id).unwrap().unwrap();
    for (version, body) in history.versions.iter_mut().zip(bodies) {
        version.state.content.body = body.to_string();
    }
    store.import_histories(vec![Ok(history)], true).unwrap();
}

fn version_of(server: &TestServer, id: &str) -> i64 {
    server.store().get_record(id).unwrap().unwrap().version
}

#[test]
fn web_edit_creates_a_confirmed_version_by_the_owner() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "original body", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let page = web.get(&format!("/records/{id}/edit"));

    let response = post_pairs(
        &web,
        &format!("/records/{id}/edit"),
        &edit_pairs(&page, Some("changed by the owner")),
    );

    assert_eq!(response.status, 303);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/records/{id}?notice=edited").as_str())
    );
    let view = api_record(&server, &id);
    assert_eq!(view["version"], 2);
    assert_eq!(view["status"], "confirmed");
    assert_eq!(view["body"], "changed by the owner");
    assert_eq!(view["updated_by"]["device"], "@web");
    assert_eq!(view["updated_by"]["action"], "edit");
    assert!(
        view["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| { source["type"] == "client" && source["device"] == "seed" })
    );
    assert!(
        view["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| source["type"] == "owner")
    );
}

#[test]
fn web_restore_brings_back_the_old_text() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "original body", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let edit_page = web.get(&format!("/records/{id}/edit"));
    assert_eq!(
        post_pairs(
            &web,
            &format!("/records/{id}/edit"),
            &edit_pairs(&edit_page, Some("changed"))
        )
        .status,
        303
    );

    let old_page = web.get(&format!("/records/{id}?version=1"));
    assert_eq!(old_page.status, 200);
    let response = post_pairs(
        &web,
        &format!("/records/{id}/restore"),
        &restore_pairs(&old_page),
    );

    assert_eq!(response.status, 303);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/records/{id}?notice=restored").as_str())
    );
    let view = api_record(&server, &id);
    assert_eq!(view["version"], 3);
    assert_eq!(view["body"], "original body");
    assert_eq!(view["status"], "confirmed");
    assert_eq!(view["updated_by"]["action"], "restore");
    assert_eq!(view["updated_by"]["restored_from"], 1);
}

#[test]
fn owner_actions_after_a_replace_import_are_conflicts() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "one", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let edit_page = web.get(&format!("/records/{id}/edit"));
    let record_page = web.get(&format!("/records/{id}"));
    let edit = edit_pairs(&edit_page, Some("typed text"));
    let confirm = confirm_pairs(&record_page, "checked");

    replace_bodies(&server, &id, &["ONE"]);

    let response = post_pairs(&web, &format!("/records/{id}/edit"), &edit);
    assert_eq!(response.status, 409, "{}", response.body);
    assert!(
        response.body.contains("changed while you edited"),
        "{}",
        response.body
    );
    assert_eq!(textarea_value(&response.body, "body"), "typed text");
    assert_eq!(api_record(&server, &id)["version"], 1);
    assert_eq!(api_record(&server, &id)["body"], "ONE");

    let response = post_pairs(&web, &format!("/records/{id}/confirm"), &confirm);
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(api_record(&server, &id)["version"], 1);

    edit_body(&server, &id, "two", None);
    let old_page = web.get(&format!("/records/{id}?version=1"));
    let restore = restore_pairs(&old_page);
    replace_bodies(&server, &id, &["ONE2", "TWO2"]);

    let response = post_pairs(&web, &format!("/records/{id}/restore"), &restore);
    assert_eq!(response.status, 409, "{}", response.body);
    let view = api_record(&server, &id);
    assert_eq!(view["version"], 2);
    assert_eq!(view["body"], "TWO2");
}

#[test]
fn web_confirm_adds_an_owner_source_with_the_note() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "body", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let page = web.get(&format!("/records/{id}"));

    let response = post_pairs(
        &web,
        &format!("/records/{id}/confirm"),
        &confirm_pairs(&page, "checked it"),
    );

    assert_eq!(response.status, 303);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/records/{id}?notice=confirmed").as_str())
    );
    let view = api_record(&server, &id);
    assert_eq!(view["status"], "confirmed");
    assert_eq!(view["updated_by"]["action"], "confirm");
    assert_eq!(view["updated_by"]["device"], "@web");
    assert!(
        view["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| { source["type"] == "owner" && source["note"] == "checked it" })
    );
}

#[test]
fn stale_edit_is_a_conflict_and_keeps_the_typed_text() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "one", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let page = web.get(&format!("/records/{id}/edit"));
    edit_body(&server, &id, "two", None);

    let response = post_pairs(
        &web,
        &format!("/records/{id}/edit"),
        &edit_pairs(&page, Some("my typed text")),
    );

    assert_eq!(response.status, 409, "{}", response.body);
    assert!(
        response.body.contains("changed while you edited"),
        "{}",
        response.body
    );
    assert_eq!(textarea_value(&response.body, "body"), "my typed text");
    assert_eq!(api_record(&server, &id)["body"], "two");
}

#[test]
fn stale_confirm_or_restore_is_a_conflict() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "one", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let page = web.get(&format!("/records/{id}"));
    let confirm = confirm_pairs(&page, "checked");
    edit_body(&server, &id, "two", None);

    let response = post_pairs(&web, &format!("/records/{id}/confirm"), &confirm);
    assert_eq!(response.status, 409);
    assert_eq!(api_record(&server, &id)["version"], 2);

    let old_page = web.get(&format!("/records/{id}?version=1"));
    let restore = restore_pairs(&old_page);
    edit_body(&server, &id, "three", None);
    let response = post_pairs(&web, &format!("/records/{id}/restore"), &restore);
    assert_eq!(response.status, 409);
    assert_eq!(api_record(&server, &id)["version"], 3);
}

#[test]
fn edit_without_changes_creates_no_version() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "body\nsecond", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let page = web.get(&format!("/records/{id}/edit"));

    let response = post_pairs(
        &web,
        &format!("/records/{id}/edit"),
        &edit_pairs(&page, None),
    );

    assert_eq!(response.status, 303);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/records/{id}?notice=unchanged").as_str())
    );
    assert_eq!(api_record(&server, &id)["version"], 1);
}

#[test]
fn edit_form_keeps_leading_newlines_of_the_body() {
    let server = TestServer::start();
    let one = create(&server, "fact", "One", "\nfirst", "global");
    let two = create(&server, "fact", "Two", "\n\nfirst", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let page = web.get(&format!("/records/{one}/edit"));
    assert!(page.body.contains(">\n\nfirst</textarea>"), "{}", page.body);
    assert_eq!(textarea_value(&page.body, "body"), "\nfirst");
    let response = post_pairs(
        &web,
        &format!("/records/{one}/edit"),
        &edit_pairs(&page, None),
    );
    assert_eq!(response.status, 303);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/records/{one}?notice=unchanged").as_str())
    );
    assert_eq!(api_record(&server, &one)["version"], 1);

    let page = web.get(&format!("/records/{two}/edit"));
    assert!(
        page.body.contains(">\n\n\nfirst</textarea>"),
        "{}",
        page.body
    );
    assert_eq!(textarea_value(&page.body, "body"), "\n\nfirst");

    let mut pairs = edit_pairs(&page, Some("\nx"));
    for (name, value) in &mut pairs {
        if *name == "scope" {
            *value = "not a repo".to_string();
        }
    }
    let response = post_pairs(&web, &format!("/records/{two}/edit"), &pairs);
    assert_eq!(response.status, 400, "{}", response.body);
    assert_eq!(textarea_value(&response.body, "body"), "\nx");
}

#[test]
fn edit_saves_lf_line_endings() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "body", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let page = web.get(&format!("/records/{id}/edit"));

    let response = post_pairs(
        &web,
        &format!("/records/{id}/edit"),
        &edit_pairs(&page, Some("a\r\nb")),
    );

    assert_eq!(response.status, 303);
    assert_eq!(api_record(&server, &id)["body"], "a\nb");
}

#[test]
fn invalid_edit_is_refused_with_the_form_kept() {
    let server = TestServer::start();
    let id = create(&server, "fact", "Title", "body", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let page = web.get(&format!("/records/{id}/edit"));
    let mut pairs = edit_pairs(&page, Some("typed body"));
    for (name, value) in &mut pairs {
        if *name == "scope" {
            *value = "not a repo".to_string();
        }
    }

    let response = post_pairs(&web, &format!("/records/{id}/edit"), &pairs);

    assert_eq!(response.status, 400, "{}", response.body);
    assert!(response.body.contains("not a repo"), "{}", response.body);
    assert!(response.body.contains("repo identity"), "{}", response.body);
    assert_eq!(textarea_value(&response.body, "body"), "typed body");
    assert_eq!(version_of(&server, &id), 1);
}

fn seed_web_run(
    server: &TestServer,
    title: &str,
    body: &str,
    seq: i64,
    run: i64,
) -> (String, RecordState) {
    let id = seed(server, "fact", title, body, "global");
    let mut store = server.store();
    let head = store.get_record(&id).unwrap().unwrap();
    let before = head.state.clone();
    let mut state = head.state.clone();
    state.content.aliases.push("a query".to_string());
    let from_fingerprint = ck::correct::state_fingerprint(&head.state);
    let to_fingerprint = ck::correct::state_fingerprint(&state);
    store
        .write_version(
            &id,
            head.version,
            state,
            &Change {
                action: Action::Consolidate,
                device: None,
                restored_from: None,
            },
        )
        .unwrap();
    rusqlite::Connection::open(server.db_path())
        .unwrap()
        .execute(
            "INSERT INTO consolidation_changes
             (run_job, seq, record_id, from_version, from_fingerprint, to_version, to_fingerprint,
              operations, created_at)
             VALUES (?1, ?2, ?3, 1, ?4, 2, ?5, ?6, '2026-12-01T00:00:00Z')",
            rusqlite::params![
                run,
                seq,
                id,
                from_fingerprint,
                to_fingerprint,
                json!([{"op": "alias", "reason": "the query matched the record", "evidence": ["query \"a query\""]}]).to_string()
            ],
        )
        .unwrap();

    (id, before)
}

fn start_web_run(server: &TestServer) -> i64 {
    let (run, _) = server
        .store()
        .start_consolidation(ck::store::consolidation::Trigger::Manual, 90, model::now())
        .unwrap();

    run
}

fn html_page(web: &Web, path: &str) -> String {
    let response = web.get(path);
    assert_eq!(response.status, 200, "{}", response.body);

    response.body
}

#[test]
fn run_page_lists_changes_with_reasons_evidence_and_diff_links() {
    let server = TestServer::start();
    let run = start_web_run(&server);
    let (id, _) = seed_web_run(&server, "Web change", "a body", 1, run);
    let mut web = Web::new(server.url());
    web.login(OWNER_PASSWORD);

    let page = html_page(&web, &format!("/consolidation/{run}"));

    assert!(page.contains("alias"), "{page}");
    assert!(page.contains("the query matched the record"), "{page}");
    assert!(page.contains("query &quot;a query&quot;"), "{page}");
    assert!(
        page.contains(&format!("href=\"/records/{id}/diff?from=1&amp;to=2\"")),
        "{page}"
    );
    let index = html_page(&web, "/consolidation");
    assert!(index.contains(&format!("/consolidation/{run}")), "{index}");
    assert!(index.contains("schedule consolidation"), "{index}");
    assert!(index.contains("schedule export"), "{index}");
}

#[test]
fn web_revert_restores_a_change_and_the_run() {
    let server = TestServer::start();
    let run = start_web_run(&server);
    let (first, first_before) = seed_web_run(&server, "First change", "one", 1, run);
    let (second, second_before) = seed_web_run(&server, "Second change", "two", 2, run);
    let mut web = Web::new(server.url());
    web.login(OWNER_PASSWORD);
    let csrf = web.csrf(&format!("/consolidation/{run}"));

    let response = web.post(
        &format!("/consolidation/{run}/changes/1/revert"),
        &[("csrf", &csrf)],
    );
    assert_eq!(response.status, 303, "{}", response.body);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/consolidation/{run}?notice=reverted").as_str())
    );
    let head = server.store().get_record(&first).unwrap().unwrap();
    assert_eq!(head.state, first_before);
    assert_eq!(head.change.device.as_deref(), Some("@web"));
    let page = html_page(&web, &format!("/consolidation/{run}?notice=reverted"));
    assert!(page.contains("Reverted as a new version."), "{page}");

    let response = web.post(&format!("/consolidation/{run}/revert"), &[("csrf", &csrf)]);
    assert_eq!(response.status, 303, "{}", response.body);
    let head = server.store().get_record(&second).unwrap().unwrap();
    assert_eq!(head.state, second_before);
}

#[test]
fn web_revert_of_a_changed_record_is_refused() {
    let server = TestServer::start();
    let run = start_web_run(&server);
    let (id, _) = seed_web_run(&server, "Changed later", "one", 1, run);
    let mut store = server.store();
    let head = store.get_record(&id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.body = "edited after the run".to_string();
    store
        .write_version(
            &id,
            head.version,
            state,
            &Change {
                action: Action::Edit,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
    let mut web = Web::new(server.url());
    web.login(OWNER_PASSWORD);
    let csrf = web.csrf(&format!("/consolidation/{run}"));
    let page = html_page(&web, &format!("/consolidation/{run}"));
    assert!(page.contains("changed since the run"), "{page}");

    let response = web.post(&format!("/consolidation/{run}/revert"), &[("csrf", &csrf)]);
    assert_eq!(response.status, 303, "{}", response.body);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/consolidation/{run}?notice=revert_refused").as_str())
    );
    let head = server.store().get_record(&id).unwrap().unwrap();
    assert_eq!(head.state.content.body, "edited after the run");
}

#[test]
fn web_revert_needs_csrf() {
    let server = TestServer::start();
    let run = start_web_run(&server);
    let (id, _) = seed_web_run(&server, "No csrf", "one", 1, run);
    let before = server.store().get_record(&id).unwrap().unwrap().state;
    let mut web = Web::new(server.url());
    web.login(OWNER_PASSWORD);

    let response = web.post(&format!("/consolidation/{run}/revert"), &[]);

    assert_eq!(response.status, 403, "{}", response.body);
    assert_eq!(
        server.store().get_record(&id).unwrap().unwrap().state,
        before
    );
}

#[test]
fn web_run_page_shows_unfinished_sweeps() {
    let server = TestServer::start();
    let run = start_web_run(&server);
    seed_web_run(&server, "Sweep change", "one", 1, run);
    let report = json!({
        "inputs": {
            "jobs": 0, "sessions": 0, "records": 0, "jobs_left": 0,
            "queries": 0, "queries_left": 0
        },
        "sweeps_unfinished": ["expire", "settle"],
        "gaps": [],
        "conflicts": [],
        "notes": [],
        "invalid": 0
    });
    rusqlite::Connection::open(server.db_path())
        .unwrap()
        .execute(
            "UPDATE consolidation_runs SET report = ?2 WHERE job_id = ?1",
            rusqlite::params![run, report.to_string()],
        )
        .unwrap();
    let mut web = Web::new(server.url());
    web.login(OWNER_PASSWORD);

    let page = html_page(&web, &format!("/consolidation/{run}"));

    let line = "unfinished sweeps: expire, settle";
    let line_at = page
        .find(line)
        .unwrap_or_else(|| panic!("no {line:?} in {page}"));
    let summary_at = page
        .find(&format!("Consolidation run {run}"))
        .unwrap_or_else(|| panic!("no summary in {page}"));
    assert!(summary_at < line_at, "the line is not after the summary");
}

#[test]
fn search_page_says_keyword_only_when_embeddings_are_off() {
    let server = TestServer::start_with_config("[embedding]\nmodel = \"none\"\n");
    common::web::ensure_owner_password(&server);
    seed(
        &server,
        "fact",
        "Deploy policy",
        "deploys run weekly",
        "global",
    );
    seed(&server, "fact", "Release notes", "deploy deploy", "global");
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let page = web.get("/records?q=deploy&all_repos=true");

    assert_eq!(page.status, 200);
    assert_eq!(
        page.body.matches("class=\"notice\"").count(),
        1,
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("Results are keyword-only: embeddings are turned off"),
        "{}",
        page.body
    );
}

fn set_status(server: &TestServer, id: &str, status: Status) {
    let mut store = server.store();
    let head = store.get_record(id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.status = status;
    store
        .write_version(id, head.version, state, &edit_change(Action::Edit))
        .unwrap();
}

fn set_updated(server: &TestServer, id: &str, at: &str) {
    rusqlite::Connection::open(server.db_path())
        .unwrap()
        .execute("UPDATE records SET updated_at = ?2 WHERE id = ?1", [id, at])
        .unwrap();
}

fn logged_in(server: &TestServer) -> Web {
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    web
}

fn position(body: &str, needle: &str) -> usize {
    body.find(needle)
        .unwrap_or_else(|| panic!("no {needle:?} in {body}"))
}

#[test]
fn docs_index_groups_scopes_by_owner() {
    let server = TestServer::start();
    create(&server, "fact", "g1", "b", "global");
    create(&server, "fact", "g2", "b", "global");
    create(&server, "fact", "a1", "b", "github.com/acme/api");
    create(&server, "fact", "w1", "b", "github.com/acme/web");
    create(&server, "fact", "w2", "b", "github.com/acme/web");
    create(&server, "fact", "z1", "b", "github.com/zed/tool");
    create(&server, "fact", "x1", "b", "gitlab.com/acme/x");
    let gone = create(&server, "fact", "o1", "b", "github.com/old/gone");
    archive(&server, &gone);
    let web = logged_in(&server);

    let page = web.get("/docs");

    assert_eq!(page.status, 200, "{}", page.body);
    assert_security_headers(&page);
    assert!(
        page.body
            .contains(r#"<a href="/docs" aria-current="page">Docs</a>"#),
        "{}",
        page.body
    );
    let body = &page.body;
    let order = [
        r#"<a href="/docs/global">Global</a> <span class="count">2</span>"#,
        "<h2>acme</h2>",
        r#"<a href="/docs/github.com/acme/api">api</a> <span class="count">1</span>"#,
        r#"<a href="/docs/github.com/acme/web">web</a> <span class="count">2</span>"#,
        "<h2>gitlab.com/acme</h2>",
        r#"<a href="/docs/gitlab.com/acme/x">x</a>"#,
        "<h2>zed</h2>",
        r#"<a href="/docs/github.com/zed/tool">tool</a>"#,
    ];
    let positions: Vec<usize> = order.iter().map(|needle| position(body, needle)).collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{body}");
    assert!(!body.contains("gone"), "{body}");

    let archived = web.get("/docs?with=archived");
    assert!(
        archived
            .body
            .contains(r#"<a href="/docs/github.com/old/gone?with=archived">gone</a>"#),
        "{}",
        archived.body
    );
    assert!(
        archived
            .body
            .contains(r#"<a href="/docs?with=archived" aria-current="page">"#),
        "{}",
        archived.body
    );

    let empty = web.get("/docs/github.com/old/gone");
    assert_eq!(empty.status, 200, "{}", empty.body);
    assert!(
        empty.body.contains("No records with these statuses."),
        "{}",
        empty.body
    );
    assert!(!empty.body.contains("<details"), "{}", empty.body);
}

#[test]
fn docs_scope_page_lists_each_record_once_in_order() {
    let server = TestServer::start();
    let scope = "github.com/acme/api";
    let decision = create(&server, "decision", "Alpha decision", "a", scope);
    set_status(&server, &decision, Status::Confirmed);
    let unverified = create(&server, "fact", "Bravo unverified", "b", scope);
    let conflict = create(&server, "fact", "Charlie conflict", "c", scope);
    set_status(&server, &conflict, Status::Conflict);
    let confirmed = create(&server, "fact", "Delta confirmed", "d", scope);
    set_status(&server, &confirmed, Status::Confirmed);
    let outdated = create(&server, "gotcha", "Echo outdated", "e", scope);
    set_status(&server, &outdated, Status::Outdated);
    let archived = create(&server, "fact", "Foxtrot archived", "f", scope);
    archive(&server, &archived);
    create(&server, "fact", "Elsewhere", "x", "global");
    for (id, at) in [
        (&decision, "2026-01-01T00:00:00Z"),
        (&unverified, "2026-01-02T00:00:00Z"),
        (&conflict, "2026-01-03T00:00:00Z"),
        (&confirmed, "2025-12-01T00:00:00Z"),
        (&outdated, "2026-01-04T00:00:00Z"),
        (&archived, "2025-06-01T00:00:00Z"),
    ] {
        set_updated(&server, id, at);
    }
    let web = logged_in(&server);
    let path = format!("/docs/{scope}");

    let cases = [
        (
            path.clone(),
            vec![&decision, &confirmed, &conflict, &unverified],
        ),
        (
            format!("{path}?with=outdated"),
            vec![&decision, &outdated, &confirmed, &conflict, &unverified],
        ),
        (
            format!("{path}?with=archived"),
            vec![
                &decision,
                &outdated,
                &confirmed,
                &conflict,
                &unverified,
                &archived,
            ],
        ),
    ];
    for (url, expected) in cases {
        let page = web.get(&url);

        assert_eq!(page.status, 200, "{url}: {}", page.body);
        let positions: Vec<usize> = expected
            .iter()
            .map(|id| {
                let link = format!(r#"href="/records/{id}""#);
                assert_eq!(page.body.matches(&link).count(), 1, "{url} {id}");

                position(&page.body, &link)
            })
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "{url}: {}",
            page.body
        );
        assert_eq!(
            page.body.matches(r#"<details class="doc">"#).count(),
            expected.len(),
            "{url}"
        );
        assert!(!page.body.contains("<details open"), "{}", page.body);
        assert!(
            !page.body.contains(r#"<h2 id="topic-"#),
            "a small scope has no headings: {}",
            page.body
        );
        assert!(!page.body.contains("Elsewhere"), "{}", page.body);
    }
    let default = web.get(&path);
    for hidden in [&outdated, &archived] {
        assert!(!default.body.contains(hidden.as_str()), "{}", default.body);
    }
}

#[test]
fn docs_scope_page_renders_markdown() {
    let server = TestServer::start();
    let id = create(
        &server,
        "fact",
        "Markdown body",
        "use `cargo test` now\n\n- one\n- two\n\n```\nlet x = 1;\n```",
        "global",
    );
    let web = logged_in(&server);

    let docs = web.get("/docs/global");

    assert!(
        docs.body.contains("<code>cargo test</code>"),
        "{}",
        docs.body
    );
    assert!(docs.body.contains("<li>one</li>"), "{}", docs.body);
    assert!(docs.body.contains("<pre><code>"), "{}", docs.body);
    let record = web.get(&format!("/records/{id}"));
    assert_eq!(record.status, 200, "{}", record.body);
    assert!(
        record.body.contains("use `cargo test` now"),
        "{}",
        record.body
    );
    assert!(
        !record.body.contains("<code>cargo test</code>"),
        "{}",
        record.body
    );
    assert!(record.body.contains(r#"name="line""#), "{}", record.body);
}

#[test]
fn docs_bad_inputs() {
    let server = TestServer::start();
    create(&server, "fact", "Title", "body", "global");
    let web = logged_in(&server);

    assert_eq!(web.get("/docs?with=bogus").status, 400);
    assert_eq!(web.get("/docs?with=").status, 200);
    assert_eq!(web.get("/docs/global?with=").status, 200);
    assert_eq!(web.get("/docs/global?with=bogus").status, 400);
    assert_eq!(web.get("/docs/not%20a%20repo").status, 404);
    assert_eq!(web.get("/docs/GitHub.com/Acme/Api").status, 404);
    assert_eq!(web.get("/docs/github.com/none/such").status, 404);
}

fn subject_records(server: &TestServer, scope: &str) -> (Vec<String>, Vec<String>) {
    let mut billing = Vec::new();
    let mut worker = Vec::new();
    for number in 0..20 {
        billing.push(create(
            server,
            "fact",
            &format!("billing invoice aa{number:02}x"),
            "billing invoice ledger entry",
            scope,
        ));
        worker.push(create(
            server,
            "fact",
            &format!("worker queue bb{number:02}x"),
            "worker queue retry job",
            scope,
        ));
    }

    (billing, worker)
}

fn indexed_count(server: &TestServer) -> i64 {
    let output = server.ck(server.root(), &["status", "--json"]);
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);

    value["embedding"]["indexed"].as_i64().unwrap_or(-1)
}

#[test]
fn docs_topics_with_test_hash() {
    let server = TestServer::start_with_config(&common::embedding::test_hash_config(&[
        &["billing", "invoice"],
        &["worker", "queue"],
    ]));
    let scope = "github.com/acme/api";
    let (billing, worker) = subject_records(&server, scope);
    let loose = create(&server, "fact", "???", "!!!", scope);
    common::embedding::wait_embedded(&server);
    common::wait_until(30, "forty vectors indexed", || indexed_count(&server) == 40);
    let web = logged_in(&server);

    let page = web.get(&format!("/docs/{scope}"));

    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains(r#"<h2 id="topic-"#), "{}", page.body);
    let sections: Vec<&str> = page.body.split(r#"<h2 id="topic-"#).skip(1).collect();
    let contents = between(&page.body, r#"<ol class="contents">"#, "</ol>");
    let heading_ids = Regex::new(r#"<h2 id="(topic-\d+)">"#).unwrap();
    let targets = Regex::new(r##"href="#(topic-\d+)""##).unwrap();
    let headed: Vec<&str> = heading_ids
        .captures_iter(&page.body)
        .map(|captures| captures.get(1).unwrap().as_str())
        .collect();
    let linked: Vec<&str> = targets
        .captures_iter(contents)
        .map(|captures| captures.get(1).unwrap().as_str())
        .collect();
    assert_eq!(headed.len(), sections.len(), "{}", page.body);
    assert_eq!(linked, headed, "{}", page.body);
    for section in &sections {
        let has_billing = billing.iter().any(|id| section.contains(id.as_str()));
        let has_worker = worker.iter().any(|id| section.contains(id.as_str()));

        assert!(!(has_billing && has_worker), "{section}");
    }
    for ids in [&billing, &worker] {
        for id in ids {
            assert_eq!(
                page.body
                    .matches(&format!(r#"href="/records/{id}""#))
                    .count(),
                1
            );
        }
    }
    let last = sections.last().unwrap();
    assert!(last.contains("Not yet sorted"), "{last}");
    assert!(last.contains(&loose), "{last}");
    assert_eq!(
        sections
            .iter()
            .filter(|section| section.contains(&loose))
            .count(),
        1
    );
    for (ids, words) in [
        (&billing, ["billing", "invoice"]),
        (&worker, ["worker", "queue"]),
    ] {
        let section = sections
            .iter()
            .find(|section| section.contains(ids[0].as_str()))
            .unwrap();
        let heading = between(section, ">", "</h2>");

        assert!(words.iter().any(|word| heading.contains(word)), "{heading}");
    }

    let again = web.get(&format!("/docs/{scope}"));
    assert_eq!(again.body, page.body);
}

#[test]
fn docs_groups_by_kind_when_embeddings_off() {
    let server = TestServer::start_with_config("[embedding]\nmodel = \"none\"\n");
    let big = "github.com/acme/big";
    for (kind, count) in [
        ("fact", 10),
        ("convention", 4),
        ("gotcha", 7),
        ("preference", 3),
        ("decision", 8),
    ] {
        for number in 0..count {
            create(&server, kind, &format!("{kind} note {number}"), "body", big);
        }
    }
    let small = "github.com/acme/small";
    for number in 0..5 {
        create(&server, "fact", &format!("small {number}"), "body", small);
    }
    let web = logged_in(&server);

    let page = web.get(&format!("/docs/{big}"));

    assert_eq!(page.status, 200, "{}", page.body);
    let headings = Regex::new(r#"<h2 id="topic-\d+">([a-z]+) <span"#).unwrap();
    let kinds: Vec<&str> = headings
        .captures_iter(&page.body)
        .map(|captures| captures.get(1).unwrap().as_str())
        .collect();
    assert_eq!(
        kinds,
        vec!["decision", "gotcha", "fact", "preference", "convention"],
        "{}",
        page.body
    );
    let few = web.get(&format!("/docs/{small}"));
    assert_eq!(few.status, 200, "{}", few.body);
    assert!(!few.body.contains(r#"<h2 id="topic-"#), "{}", few.body);
    assert_eq!(few.body.matches(r#"<details class="doc">"#).count(), 5);
}
