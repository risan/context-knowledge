use maud::{DOCTYPE, Markup, PreEscaped, html};

use crate::api::{MatchKind, SearchHit};
use crate::model::Status;
use crate::store::web::{BrowseRow, Facets};
use crate::web::Notice;
use crate::web::auth::WebSession;

pub const STYLE: &str = r#"
:root { color-scheme: light; }
body { font-family: system-ui, -apple-system, "Segoe UI", sans-serif; margin: 0 auto; max-width: 64rem; padding: 1rem 2rem 4rem; line-height: 1.5; color: #1b1b1b; background: #fff; }
header { border-bottom: 1px solid #ddd; padding-bottom: .75rem; margin-bottom: 1.5rem; }
header nav { display: flex; gap: 1rem; align-items: center; }
header form { margin: 0 0 0 auto; }
a { color: #0645ad; }
h1 { font-size: 1.6rem; line-height: 1.2; }
h2 { font-size: 1.2rem; margin-top: 2rem; }
table { border-collapse: collapse; width: 100%; margin: .5rem 0 1rem; }
th, td { border-bottom: 1px solid #e4e4e4; padding: .3rem .5rem; text-align: left; vertical-align: top; }
th { font-weight: 600; background: #f7f7f7; }
td.pre { white-space: pre-wrap; font-family: ui-monospace, monospace; font-size: .9rem; }
form.inline { display: inline; }
.filters { display: flex; flex-wrap: wrap; gap: .75rem; align-items: end; margin: .75rem 0; }
.filters label { display: flex; flex-direction: column; font-size: .85rem; }
.pager { display: flex; gap: 1rem; margin: 1rem 0; }
.notice { background: #eef6ee; border: 1px solid #b9d8b9; padding: .5rem 1rem; }
.error { background: #fbecec; border: 1px solid #e0b4b4; padding: .5rem 1rem; }
.status { font-size: .8rem; padding: .05rem .45rem; border-radius: .6rem; background: #eee; }
.status-confirmed { background: #d9efd9; }
.status-unverified { background: #fdf0d5; }
.status-outdated { background: #e8e8e8; }
.status-conflict { background: #f6d6d6; }
.status-archived { background: #ddd; }
.warning { background: #fdf0d5; border: 1px solid #e6cf9a; padding: .5rem 1rem; }
textarea { width: 100%; font-family: ui-monospace, monospace; font-size: .9rem; }
table.lines td.num { width: 3rem; color: #666; text-align: right; }
table.lines td.check { width: 2rem; }
del { background: #fbe0e0; }
ins { background: #ddf2dd; text-decoration: none; }
tr.folded td { color: #777; font-style: italic; }
fieldset { border: 1px solid #ddd; margin: 1rem 0; padding: .5rem 1rem; }
"#;

fn status_span(status: Status) -> Markup {
    html! {
        span class=(format!("status status-{}", status.as_str())) { (status.as_str()) }
    }
}

pub fn layout(
    title: &str,
    session: Option<&WebSession>,
    notice: Option<Notice>,
    body: Markup,
) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " — Context Knowledge" }
                style { (PreEscaped(STYLE)) }
            }
            body {
                @if let Some(session) = session {
                    header {
                        nav {
                            a href="/records" { "Records" }
                            form method="post" action="/logout" {
                                input type="hidden" name="csrf" value=(session.csrf);
                                button type="submit" { "Log out" }
                            }
                        }
                    }
                }
                main {
                    @if let Some(notice) = notice {
                        p class="notice" { (notice.text()) }
                    }
                    (body)
                }
            }
        }
    }
}

pub fn login_form(message: Option<&str>) -> Markup {
    html! {
        h1 { "Context Knowledge" }
        @if let Some(message) = message {
            p class="error" { (message) }
        }
        form method="post" action="/login" {
            label {
                "Owner password"
                input type="password" name="password" autocomplete="current-password";
            }
            button type="submit" { "Log in" }
        }
    }
}

pub fn error_body(message: &str) -> Markup {
    html! {
        h1 { "Error" }
        p class="error" { (message) }
        p { a href="/records" { "Back to the records" } }
    }
}

pub fn textarea(name: &str, value: &str, rows: u32) -> Markup {
    html! {
        textarea name=(name) rows=(rows) { "\n" (value) }
    }
}

pub struct ListState<'a> {
    pub q: Option<&'a str>,
    pub scope: Option<&'a str>,
    pub kind: Option<&'a str>,
    pub status: Option<Status>,
    pub all_repos: bool,
    pub history: bool,
    pub page: usize,
    pub has_next: bool,
    pub facets: &'a Facets,
    pub rows: &'a [BrowseRow],
    pub hits: Option<&'a [SearchHit]>,
}

fn list_url(state: &ListState<'_>, page: usize) -> String {
    let mut pairs: Vec<(&str, String)> = Vec::new();
    if let Some(scope) = state.scope {
        pairs.push(("scope", scope.to_string()));
    }
    if let Some(kind) = state.kind {
        pairs.push(("kind", kind.to_string()));
    }
    if let Some(status) = state.status {
        pairs.push(("status", status.as_str().to_string()));
    }
    pairs.push(("page", page.to_string()));

    format!(
        "/records?{}",
        serde_urlencoded::to_string(&pairs).unwrap_or_default()
    )
}

fn match_text(kind: &MatchKind) -> &'static str {
    match kind {
        MatchKind::Id => "id",
        MatchKind::Title => "title",
        MatchKind::Alias => "alias",
        MatchKind::Keyword => "keyword",
        MatchKind::Semantic => "semantic",
    }
}

pub fn list_page(_session: &WebSession, state: &ListState<'_>) -> Markup {
    html! {
        h1 { "Records" }
        form method="get" action="/records" class="filters" {
            label {
                "Search"
                input type="search" name="q" value=(state.q.unwrap_or(""));
            }
            label {
                input type="checkbox" name="all_repos" value="true" checked[state.all_repos];
                " all repositories"
            }
            label {
                input type="checkbox" name="history" value="true" checked[state.history];
                " include history"
            }
            button type="submit" { "Search" }
        }
        form method="get" action="/records" class="filters" {
            label {
                "Repository"
                select name="scope" {
                    option value="" { "any scope" }
                    @for (scope, count) in &state.facets.scopes {
                        option value=(scope) selected[state.scope == Some(scope.as_str())] {
                            (scope) " (" (count) ")"
                        }
                    }
                }
            }
            label {
                "Kind"
                select name="kind" {
                    option value="" { "any kind" }
                    @for (kind, count) in &state.facets.kinds {
                        option value=(kind) selected[state.kind == Some(kind.as_str())] {
                            (kind) " (" (count) ")"
                        }
                    }
                }
            }
            label {
                "Status"
                select name="status" {
                    option value="" { "any status" }
                    @for status in Status::ALL {
                        option value=(status.as_str()) selected[state.status == Some(status)] {
                            (status.as_str())
                        }
                    }
                }
            }
            button type="submit" { "Filter" }
        }
        @if let Some(hits) = state.hits {
            @if hits.is_empty() {
                p { "No results." }
            } @else {
                table {
                    thead {
                        tr { th { "ID" } th { "Status" } th { "Scope" } th { "Title" } th { "Snippet" } th { "Match" } }
                    }
                    tbody {
                        @for hit in hits {
                            tr {
                                td { a href=(format!("/records/{}", hit.id)) { (hit.id) } }
                                td { (status_span(hit.status)) }
                                td { (hit.scope) }
                                td { (hit.title) }
                                td { (hit.snippet) }
                                td { (match_text(&hit.match_kind)) }
                            }
                        }
                    }
                }
            }
        } @else {
            @if state.rows.is_empty() {
                p { "No records." }
            } @else {
                table {
                    thead {
                        tr { th { "ID" } th { "Status" } th { "Scope" } th { "Kind" } th { "Title" } th { "Updated" } }
                    }
                    tbody {
                        @for row in state.rows {
                            tr {
                                td { a href=(format!("/records/{}", row.id)) { (row.id) } }
                                td { (status_span(row.status)) }
                                td { (row.scope) }
                                td { (row.kind) }
                                td { (row.title) }
                                td { (row.updated_at) }
                            }
                        }
                    }
                }
            }
            div class="pager" {
                @if state.page > 1 {
                    a href=(list_url(state, state.page - 1)) { "Previous" }
                }
                @if state.has_next {
                    a href=(list_url(state, state.page + 1)) { "Next" }
                }
            }
        }
    }
}
