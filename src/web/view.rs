use maud::{DOCTYPE, Markup, PreEscaped, html};

use crate::api::{
    Direction, MatchKind, RecordView, RelatedItem, RunReportView, RunSummary, ScheduleStatus,
    SearchHit,
};
use crate::correct::{Marks, Origin, state_fingerprint};
use crate::model::{Source, Status};
use crate::store::StoredRecord;
use crate::store::corrections::CorrectionJob;
use crate::store::web::{BrowseRow, DocRecord, DocsStatuses, Facets, VersionSummary};
use crate::web::Notice;
use crate::web::auth::WebSession;
use crate::web::diff::{DiffRow, body_rows, field_changes, link_text, list_changes};
use crate::web::markdown;

pub const STYLE: &str = r#"
:root { color-scheme: light; }
* { box-sizing: border-box; }
body { margin: 0; background: #f2f3f5; color: #1d2025; font: 13px/1.4 system-ui, -apple-system, "Segoe UI", Roboto, Arial, sans-serif; }
a { color: #2563eb; text-decoration: none; }
a:hover { text-decoration: underline; }
:focus-visible { outline: 2px solid #2563eb; outline-offset: 1px; }
td[title] a:focus-visible { outline-offset: -2px; }
h1 { font-size: 16px; line-height: 1.3; font-weight: 600; margin: 0 0 8px; overflow-wrap: anywhere; }
h2, h3, h4 { font-size: 13px; font-weight: 600; margin: 0 0 6px; }
h3, h4 { margin-top: 8px; }
p { margin: 0 0 6px; }
ul { margin: 0 0 6px; padding-left: 18px; }
form { margin: 0; }
button, .btn { display: inline-block; font: inherit; line-height: 18px; padding: 2px 10px; border: 1px solid #c4c9d0; border-radius: 3px; background: #fff; color: #1d2025; cursor: pointer; }
button:hover, .btn:hover { background: #f4f6f8; text-decoration: none; }
.primary { background: #2563eb; border-color: #2563eb; color: #fff; }
.primary:hover { background: #1d4ed8; }
input, select, textarea { font: inherit; padding: 2px 6px; border: 1px solid #c4c9d0; border-radius: 3px; background: #fff; color: #1d2025; }
input[type=checkbox] { margin: 0 4px 0 0; vertical-align: middle; }
textarea { width: 100%; }
label > textarea { display: block; margin-top: 2px; }
code, textarea, td.pre, td.num, table.list td:first-child, table.list td:nth-child(3) { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; }
header.top { display: flex; align-items: center; gap: 16px; height: 40px; padding: 0 16px; background: #fff; border-bottom: 1px solid #d8dbe0; }
.brand { font-size: 14px; font-weight: 600; }
header.top nav { display: flex; align-self: stretch; }
header.top nav a { display: flex; align-items: center; padding: 0 10px; color: #3d434b; border-bottom: 2px solid transparent; }
header.top nav a:hover { color: #1d2025; text-decoration: none; }
header.top nav a[aria-current] { color: #2563eb; border-bottom-color: #2563eb; font-weight: 600; }
header.top form { margin-left: auto; }
main { padding: 12px 16px 24px; }
nav.crumbs { font-size: 12px; color: #5f6670; margin-bottom: 4px; }
.panel { background: #fff; border: 1px solid #d8dbe0; border-radius: 3px; padding: 8px 10px; margin-bottom: 12px; }
.panel > :last-child { margin-bottom: 0; }
.head { display: flex; align-items: center; gap: 8px; margin-bottom: 6px; }
.head > h2 { margin: 0; }
.head > form { margin-left: auto; }
.muted, .count { color: #5f6670; }
table { width: 100%; border-collapse: separate; border-spacing: 0; }
th, td { padding: 4px 8px; text-align: left; vertical-align: top; border-bottom: 1px solid #eceef1; }
th { position: sticky; top: 0; z-index: 1; background: #f6f7f9; color: #5f6670; font-weight: 600; white-space: nowrap; border-bottom-color: #d8dbe0; }
tbody tr:hover { background: #f4f6f8; }
tbody tr:last-child td { border-bottom: 0; }
table.list td { white-space: nowrap; }
td[title] { max-width: 0; width: 40%; overflow: hidden; text-overflow: ellipsis; }
td.pre { white-space: pre-wrap; overflow-wrap: anywhere; }
td.num, td.check { width: 1%; white-space: nowrap; }
td.check { padding-right: 0; }
td.check input { width: 12px; height: 12px; margin: 2px 0 0; }
td.num { text-align: right; color: #8a9099; }
tr.folded td { color: #8a9099; font-style: italic; }
del { background: #fbe0e0; }
ins { background: #ddf2dd; text-decoration: none; }
.status { display: inline-block; padding: 0 5px; border: 1px solid #d5d9df; border-radius: 2px; background: #eef0f3; color: #4b525c; font-size: 12px; line-height: 16px; font-weight: 600; }
.status-confirmed { background: #e6f4ea; border-color: #b6dfc1; color: #1e6b34; }
.status-unverified { background: #fff4db; border-color: #f0d595; color: #7a5400; }
.status-conflict { background: #fde8e8; border-color: #f3b9b9; color: #9b1c1c; }
.status-archived { background: #f4f4f4; border-color: #dddddd; color: #6b6b6b; }
.notice, .error, .warning { padding: 6px 10px; border: 1px solid; border-radius: 3px; margin: 0 0 8px; }
.notice { background: #ecf6ee; border-color: #b7dcbf; color: #1d4d2a; }
.error { background: #fdecec; border-color: #efbcbc; color: #7a1c1c; }
.warning { background: #fdf6e3; border-color: #ecd9a6; color: #5c4300; }
.toolbar { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 16px; padding: 6px 10px; margin-bottom: 8px; background: #fff; border: 1px solid #d8dbe0; border-radius: 3px; }
.row, .row label { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
.toolbar input[type=search] { width: 260px; }
.toolbar .count { margin-left: auto; }
.pager { display: flex; gap: 12px; margin: 8px 0; }
.picker { margin-top: 8px; }
.marks { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 8px; align-items: end; margin-top: 8px; }
.detail { display: grid; grid-template-columns: minmax(0, 1fr) 380px; gap: 12px; align-items: start; }
dl.kv { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 2px 12px; margin: 0; }
dl.kv dt { color: #5f6670; }
dl.kv dd { margin: 0; overflow-wrap: anywhere; }
article.job { padding: 6px 0; border-top: 1px solid #eceef1; }
article.job:first-of-type { border-top: 0; padding-top: 0; }
.fields label { display: grid; grid-template-columns: 220px minmax(0, 1fr); gap: 12px; align-items: start; margin-bottom: 6px; }
.fields input { width: 100%; }
.fields .submit { padding-left: 232px; }
.login { max-width: 320px; margin: 48px auto 0; }
.login label { display: block; margin-bottom: 8px; }
.login input { display: block; width: 100%; margin-top: 4px; }
.switch { display: flex; flex-wrap: wrap; gap: 4px 14px; margin: 0 0 8px; }
.switch a[aria-current] { color: #1d2025; font-weight: 600; }
ul.index { list-style: none; margin: 0; padding: 0; columns: 3 260px; }
ul.index li { padding: 1px 0; break-inside: avoid; }
.contents { columns: 3 260px; margin: 0 0 12px; padding-left: 18px; }
details.doc { border-top: 1px solid #eceef1; }
details.doc > summary { cursor: pointer; padding: 4px 6px; }
details.doc > summary:hover { background: #f4f6f8; }
.doc-title { margin-right: 6px; overflow-wrap: anywhere; }
.kind { display: inline-block; padding: 0 5px; border: 1px solid #d5d9df; border-radius: 2px; color: #5f6670; font-size: 12px; line-height: 16px; }
.doc-body { padding: 2px 10px 8px 22px; }
.md { overflow-wrap: anywhere; }
.md pre { margin: 0 0 6px; padding: 6px 8px; background: #f6f7f9; border: 1px solid #eceef1; border-radius: 3px; white-space: pre-wrap; }
.md ol { margin: 0 0 6px; padding-left: 22px; }
@media (max-width: 1100px) { .detail { grid-template-columns: minmax(0, 1fr); } }
@media (max-width: 900px) { .fields label { grid-template-columns: minmax(0, 1fr); gap: 2px; } .fields .submit { padding-left: 0; } }
"#;

fn status_span(status: Status) -> Markup {
    html! {
        span class=(format!("status status-{}", status.as_str())) { (status.as_str()) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Records,
    Docs,
    Consolidation,
}

fn top_bar(session: &WebSession, section: Section) -> Markup {
    html! {
        header class="top" {
            span class="brand" { "Context Knowledge" }
            nav {
                a href="/records" aria-current=[(section == Section::Records).then_some("page")] { "Records" }
                a href="/docs" aria-current=[(section == Section::Docs).then_some("page")] { "Docs" }
                a href="/consolidation" aria-current=[(section == Section::Consolidation).then_some("page")] { "Consolidation" }
            }
            form method="post" action="/logout" {
                input type="hidden" name="csrf" value=(session.csrf);
                button type="submit" { "Log out" }
            }
        }
    }
}

fn crumbs(section: Section, rest: Markup) -> Markup {
    let (href, label) = match section {
        Section::Records => ("/records", "Records"),
        Section::Docs => ("/docs", "Docs"),
        Section::Consolidation => ("/consolidation", "Consolidation"),
    };

    html! {
        nav class="crumbs" aria-label="Breadcrumb" {
            a href=(href) { (label) }
            " / " (rest)
        }
    }
}

fn document(title: &str, header: Option<Markup>, notice: Option<Notice>, body: Markup) -> Markup {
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
                @if let Some(header) = header {
                    (header)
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

pub fn layout(
    title: &str,
    session: &WebSession,
    section: Section,
    notice: Option<Notice>,
    body: Markup,
) -> Markup {
    document(title, Some(top_bar(session, section)), notice, body)
}

pub fn plain_layout(title: &str, body: Markup) -> Markup {
    document(title, None, None, body)
}

pub fn login_form(message: Option<&str>) -> Markup {
    html! {
        section class="panel login" {
            h1 { "Context Knowledge" }
            @if let Some(message) = message {
                p class="error" { (message) }
            }
            form method="post" action="/login" {
                label {
                    "Owner password"
                    input type="password" name="password" autocomplete="current-password";
                }
                button type="submit" class="primary" { "Log in" }
            }
        }
    }
}

pub fn error_body(message: &str) -> Markup {
    html! {
        section class="panel" {
            h1 { "Error" }
            p class="error" { (message) }
            p { a href="/records" { "Back to the records" } }
        }
    }
}

pub fn textarea(name: &str, value: &str, rows: u32) -> Markup {
    html! {
        textarea name=(name) rows=(rows) { "\n" (value) }
    }
}

pub struct ListState<'a> {
    pub keyword_only: Option<&'a str>,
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

fn count_text(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

pub struct DocsIndexRepo {
    pub name: String,
    pub scope: String,
    pub count: i64,
}

pub struct DocsIndexOwner {
    pub label: String,
    pub repos: Vec<DocsIndexRepo>,
}

/// One heading and the records under it, already in display order.
pub struct DocsGroup<'a> {
    pub label: &'a str,
    pub records: Vec<&'a DocRecord>,
}

fn path_segments(scope: &str) -> String {
    let mut out = String::new();
    for byte in scope.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }

    out
}

fn docs_url(path: &str, statuses: DocsStatuses) -> String {
    match statuses.query_value() {
        Some(with) => format!("{path}?with={with}"),
        None => path.to_string(),
    }
}

fn docs_switch(path: &str, current: DocsStatuses) -> Markup {
    let choices = [
        (DocsStatuses::Default, "Confirmed, unverified, conflict"),
        (DocsStatuses::WithOutdated, "Also outdated"),
        (DocsStatuses::WithArchived, "Also outdated and archived"),
    ];

    html! {
        nav class="switch" aria-label="Statuses shown" {
            @for (statuses, text) in choices {
                a href=(docs_url(path, statuses)) aria-current=[(statuses == current).then_some("page")] { (text) }
            }
        }
    }
}

pub fn docs_index(
    global: Option<i64>,
    owners: &[DocsIndexOwner],
    statuses: DocsStatuses,
) -> Markup {
    html! {
        h1 { "Docs" }
        (docs_switch("/docs", statuses))
        @if global.is_none() && owners.is_empty() {
            p class="muted" { "No records with these statuses." }
        }
        @if let Some(count) = global {
            section class="panel" {
                ul class="index" {
                    li {
                        a href=(docs_url("/docs/global", statuses)) { "Global" }
                        " " span class="count" { (count) }
                    }
                }
            }
        }
        @for owner in owners {
            section class="panel" {
                h2 { (owner.label) }
                ul class="index" {
                    @for repo in &owner.repos {
                        li {
                            a href=(docs_url(&format!("/docs/{}", path_segments(&repo.scope)), statuses)) { (repo.name) }
                            " " span class="count" { (repo.count) }
                        }
                    }
                }
            }
        }
    }
}

fn doc_record(record: &DocRecord) -> Markup {
    html! {
        details class="doc" {
            summary {
                span class="doc-title" { (record.title) }
                span class="kind" { (record.kind) }
                " "
                (status_span(record.status))
            }
            div class="doc-body" {
                div class="md" { (markdown::render(&record.body)) }
                p { a href=(format!("/records/{}", record.id)) { "Open record" } }
            }
        }
    }
}

pub fn docs_scope_page(
    scope: &str,
    groups: &[DocsGroup<'_>],
    headings: bool,
    statuses: DocsStatuses,
) -> Markup {
    let total: usize = groups.iter().map(|group| group.records.len()).sum();
    let heading = if scope == "global" { "Global" } else { scope };

    html! {
        (crumbs(Section::Docs, html! { (heading) }))
        h1 { (heading) }
        (docs_switch(&format!("/docs/{}", path_segments(scope)), statuses))
        @if total == 0 {
            p class="muted" { "No records with these statuses." }
        } @else {
            p class="muted" { (count_text(total, "record")) }
            @if headings {
                ol class="contents" {
                    @for (index, group) in groups.iter().enumerate() {
                        li {
                            a href=(format!("#topic-{}", index + 1)) { (group.label) }
                            " " span class="count" { (group.records.len()) }
                        }
                    }
                }
            }
            @for (index, group) in groups.iter().enumerate() {
                section class="panel" {
                    @if headings {
                        h2 id=(format!("topic-{}", index + 1)) {
                            (group.label) " " span class="count" { (group.records.len()) }
                        }
                    }
                    @for record in &group.records {
                        (doc_record(record))
                    }
                }
            }
        }
    }
}

pub fn list_page(_session: &WebSession, state: &ListState<'_>) -> Markup {
    let count = match state.hits {
        Some(hits) => count_text(hits.len(), "result"),
        None => format!(
            "{} · page {}",
            count_text(state.rows.len(), "record"),
            state.page
        ),
    };

    html! {
        h1 { "Records" }
        div class="toolbar" {
            form method="get" action="/records" class="row" {
                input type="search" name="q" value=(state.q.unwrap_or("")) placeholder="Search records" aria-label="Search";
                // The repository chosen in the filter form below scopes the search too.
                @if let Some(scope) = state.scope {
                    input type="hidden" name="scope" value=(scope);
                }
                label {
                    input type="checkbox" name="all_repos" value="true" checked[state.all_repos];
                    " all repositories"
                }
                label {
                    input type="checkbox" name="history" value="true" checked[state.history];
                    " include history"
                }
                button type="submit" class="primary" { "Search" }
            }
            form method="get" action="/records" class="row" {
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
            span class="count" { (count) }
        }
        @if let Some(text) = state.keyword_only {
            p class="notice" { (text) }
        }
        @if let Some(hits) = state.hits {
            @if hits.is_empty() {
                p { "No results." }
            } @else {
                div class="panel" {
                    table class="list" {
                        thead {
                            tr { th { "ID" } th { "Status" } th { "Scope" } th { "Title" } th { "Snippet" } th { "Match" } }
                        }
                        tbody {
                            @for hit in hits {
                                tr {
                                    td { a href=(format!("/records/{}", hit.id)) { (hit.id) } }
                                    td { (status_span(hit.status)) }
                                    td { (hit.scope) }
                                    td title=(hit.title) {
                                        a href=(format!("/records/{}", hit.id)) { (hit.title) }
                                    }
                                    td title=(hit.snippet) { (hit.snippet) }
                                    td { (match_text(&hit.match_kind)) }
                                }
                            }
                        }
                    }
                }
            }
        } @else {
            @if state.rows.is_empty() {
                p { "No records." }
            } @else {
                div class="panel" {
                    table class="list" {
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
                                    td title=(row.title) {
                                        a href=(format!("/records/{}", row.id)) { (row.title) }
                                    }
                                    td { (row.updated_at) }
                                }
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

fn source_body(source: &Source) -> Markup {
    match source {
        Source::Client { device, added_at } => {
            html! { "client " (device) ", added " (added_at) }
        }
        Source::Owner { note, added_at } => {
            html! {
                "owner, added " (added_at)
                @if let Some(note) = note {
                    ": " (note)
                }
            }
        }
        Source::Session {
            harness,
            session,
            quotes,
            added_at,
        } => {
            html! {
                "session " (harness) "/" (session) ", added " (added_at)
                ul {
                    @for quote in quotes {
                        li {
                            "[" (quote.author.as_str()) " "
                            (quote.at.map(|at| at.to_string()).unwrap_or_else(|| "unknown time".to_string()))
                            "] " (quote.text)
                        }
                    }
                }
            }
        }
        Source::RepoCheck {
            repo,
            commit,
            paths,
            result,
            added_at,
        } => {
            html! {
                "repo check " (repo) " at " (commit) ": " (result)
                " (paths: " (paths.join(", ")) "), added " (added_at)
            }
        }
    }
}

fn lines_table(body: &str) -> Markup {
    let lines = crate::correct::body_lines(body);
    html! {
        @if lines.is_empty() {
            p { "(empty body)" }
        } @else {
            table class="lines" {
                tbody {
                    @for (index, line) in lines.iter().enumerate() {
                        tr {
                            td class="num" { (index + 1) }
                            td class="pre" { (line) }
                        }
                    }
                }
            }
        }
    }
}

fn origin_text(origin: &Origin) -> String {
    match origin {
        Origin::Owner => "owner".to_string(),
        Origin::Agent { device } => format!("agent {device}"),
    }
}

fn marks_text(marks: &Marks) -> String {
    let mut parts: Vec<String> = Vec::new();
    if marks.title {
        parts.push("title".to_string());
    }
    for (from, to) in &marks.runs {
        if from == to {
            parts.push(format!("line {from}"));
        } else {
            parts.push(format!("lines {from}-{to}"));
        }
    }
    if parts.is_empty() {
        return "nothing".to_string();
    }

    parts.join(", ")
}

fn related_rows(items: &[RelatedItem], direction: Direction) -> Markup {
    html! {
        @for item in items.iter().filter(|item| item.direction == direction) {
            li {
                "(" (item.link_type) ") "
                a href=(format!("/records/{}", item.id)) { code { (item.id) } }
                " " (item.title) " " (status_span(item.status))
            }
        }
    }
}

fn version_rows(id: &str, versions: &[VersionSummary]) -> Markup {
    html! {
        @for version in versions {
            tr {
                td { a href=(format!("/records/{id}?version={}", version.version)) { "v" (version.version) } }
                td { (version.created_at) }
                td { (version.action.as_str()) }
                td { (version.device.clone().unwrap_or_else(|| "server".to_string())) }
                td { (version.status.as_str()) }
                td { (version.title) }
            }
        }
    }
}

fn job_outcome(id: &str, job: &CorrectionJob, csrf: &str) -> Markup {
    html! {
        @if let Some(stats) = &job.stats {
            @if stats["outcome"] == "applied" {
                p {
                    "Applied as version " (stats["version"].as_i64().unwrap_or(0))
                    " — " a href=(format!(
                        "/records/{id}/diff?from={}&to={}",
                        stats["from_version"].as_i64().unwrap_or(0),
                        stats["version"].as_i64().unwrap_or(0),
                    )) { "compare" }
                }
            } @else {
                p { "No change." }
            }
        }
        // A retried job keeps its last error; show it only while the job is failed.
        @if job.state == crate::api::JobState::Failed {
            @if let Some(error) = &job.last_error {
                p class="error" { (error) }
            }
            form method="post" action=(format!("/records/{id}/jobs/{}/retry", job.id)) {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" { "Retry" }
            }
        }
    }
}

pub fn correction_form(head: &StoredRecord, csrf: &str) -> Markup {
    let fingerprint = state_fingerprint(&head.state);
    let lines = crate::correct::body_lines(&head.state.content.body);

    html! {
        form method="post" action=(format!("/records/{}/corrections", head.id)) {
            input type="hidden" name="csrf" value=(csrf);
            input type="hidden" name="base_version" value=(head.version);
            input type="hidden" name="base_fingerprint" value=(fingerprint);
            @if lines.is_empty() {
                p { "(empty body)" }
            } @else {
                table class="lines" {
                    tbody {
                        @for (index, line) in lines.iter().enumerate() {
                            tr {
                                td class="check" { input type="checkbox" name="line" value=(index + 1); }
                                td class="num" { (index + 1) }
                                td class="pre" { (line) }
                            }
                        }
                    }
                }
            }
            div class="marks" {
                label {
                    input type="checkbox" name="title" value="1";
                    " the title"
                }
                label { "What is wrong with the marked parts?" (textarea("note", "", 2)) }
                button type="submit" { "Mark inaccurate" }
            }
        }
    }
}

pub struct RecordPage<'a> {
    pub view: &'a RecordView,
    pub head: &'a StoredRecord,
    pub old: Option<&'a StoredRecord>,
    pub related: &'a [RelatedItem],
    pub versions: &'a [VersionSummary],
    pub jobs: &'a [CorrectionJob],
}

pub fn record_body(session: &WebSession, page: &RecordPage<'_>) -> Markup {
    let view = page.view;
    let id = view.id.as_str();
    let showing_old = view.version < view.current_version;
    let default_from = if view.current_version > 1 {
        view.current_version - 1
    } else {
        view.current_version
    };

    html! {
        (crumbs(Section::Records, html! { code { (id) } }))
        h1 { (view.title) }
        div class="detail" {
            div {
                @if showing_old {
                    div class="warning" {
                        "You are viewing version " (view.version) " of " (view.current_version) "."
                    }
                    @if let Some(old) = page.old && old.version == view.version {
                        form method="post" action=(format!("/records/{id}/restore")) class="row" {
                            input type="hidden" name="csrf" value=(session.csrf);
                            input type="hidden" name="base_version" value=(page.head.version);
                            input type="hidden" name="base_fingerprint" value=(state_fingerprint(&page.head.state));
                            input type="hidden" name="version" value=(old.version);
                            input type="hidden" name="version_fingerprint" value=(state_fingerprint(&old.state));
                            button type="submit" class="primary" { "Restore this version (as a new confirmed version)" }
                        }
                    }
                    p { a href=(format!("/records/{id}")) { "Go to the current version" } }
                }
                section class="panel" {
                    div class="head" {
                        h2 { "Body" }
                        @if !showing_old {
                            span class="muted" { "Tick lines, then Mark inaccurate below" }
                        }
                    }
                    @if showing_old {
                        (lines_table(&view.body))
                    } @else {
                        (correction_form(page.head, &session.csrf))
                    }
                }
                @if !view.conflict_with.is_empty() {
                    section id="conflict" class="panel" {
                        h2 { "Conflict" }
                        @for side in &view.conflict_with {
                            article {
                                h3 {
                                    a href=(format!("/records/{}", side.id)) { code { (side.id) } }
                                    " v" (side.version) " " (status_span(side.status))
                                }
                                p { (side.title) " · " code { (side.scope) } }
                                (lines_table(&side.body))
                                h4 { "Sources" }
                                ul {
                                    @for source in &side.sources {
                                        li { (source_body(source)) }
                                    }
                                }
                            }
                        }
                    }
                }
                section id="corrections" class="panel" {
                    h2 { "Corrections" }
                    @if page.jobs.is_empty() {
                        p { "No corrections." }
                    } @else {
                        @for job in page.jobs {
                            article class="job" {
                                p {
                                    "#" (job.id) " " (job.state.as_str()) " " (job.created_at)
                                    " by " (origin_text(&job.progress.origin))
                                }
                                p { "Marked: " (marks_text(&job.progress.marks)) }
                                p { "Note: " (job.progress.note) }
                                (job_outcome(id, job, &session.csrf))
                            }
                        }
                    }
                }
                section id="history" class="panel" {
                    h2 { "History" }
                    table {
                        thead {
                            tr {
                                th { "Version" } th { "Time" } th { "Action" } th { "By" } th { "Status" } th { "Title" }
                            }
                        }
                        tbody { (version_rows(id, page.versions)) }
                    }
                    form method="get" action=(format!("/records/{id}/diff")) class="row picker" {
                        label {
                            "From "
                            select name="from" {
                                @for version in page.versions {
                                    option value=(version.version) selected[version.version == default_from] { "v" (version.version) }
                                }
                            }
                        }
                        label {
                            " to "
                            select name="to" {
                                @for version in page.versions {
                                    option value=(version.version) selected[version.version == view.current_version] { "v" (version.version) }
                                }
                            }
                        }
                        button type="submit" { "Compare" }
                    }
                }
            }
            aside {
                section class="panel" {
                    h2 { "Details" }
                    dl class="kv" {
                        dt { "ID" }
                        dd { code { (id) } }
                        dt { "Version" }
                        dd { "v" (view.version) " of v" (view.current_version) }
                        dt { "Status" }
                        dd { (status_span(view.status)) }
                        dt { "Kind" }
                        dd { (view.kind) }
                        dt { "Scope" }
                        dd { code { (view.scope) } }
                        @if let Some(window) = crate::cli::output::window_text(view.valid_from, view.valid_until) {
                            dt { "Valid" }
                            dd { (window) }
                        }
                        @if !view.aliases.is_empty() {
                            dt { "Aliases" }
                            dd { (view.aliases.join(", ")) }
                        }
                        dt { "Last change" }
                        dd {
                            (view.updated_by.action) " by "
                            (view.updated_by.device.clone().unwrap_or_else(|| "server".to_string()))
                            " at " (view.updated_at)
                            @if let Some(version) = view.updated_by.restored_from {
                                " (restore from v" (version) ")"
                            }
                        }
                    }
                }
                @if !showing_old {
                    section class="panel" {
                        h2 { "Actions" }
                        p { a class="btn" href=(format!("/records/{id}/edit")) { "Edit" } }
                        form method="post" action=(format!("/records/{id}/confirm")) {
                            input type="hidden" name="csrf" value=(session.csrf);
                            input type="hidden" name="base_version" value=(page.head.version);
                            input type="hidden" name="base_fingerprint" value=(state_fingerprint(&page.head.state));
                            label { "Confirm with a note (optional)" (textarea("note", "", 2)) }
                            button type="submit" class="primary" { "Confirm" }
                        }
                    }
                }
                section id="sources" class="panel" {
                    h2 { "Sources" }
                    @if view.sources.is_empty() {
                        p { "No sources." }
                    } @else {
                        ul {
                            @for source in &view.sources {
                                li { (source_body(source)) }
                            }
                        }
                    }
                }
                section id="links-out" class="panel" {
                    h2 { "Links out" }
                    @if page.related.iter().any(|item| item.direction == Direction::Out) {
                        ul { (related_rows(page.related, Direction::Out)) }
                    } @else {
                        p class="muted" { "None." }
                    }
                }
                section id="links-in" class="panel" {
                    h2 { "Links in" }
                    @if page.related.iter().any(|item| item.direction == Direction::In) {
                        ul { (related_rows(page.related, Direction::In)) }
                    } @else {
                        p class="muted" { "None." }
                    }
                }
            }
        }
    }
}

fn diff_row(row: &DiffRow) -> Markup {
    match row {
        DiffRow::Same { old, new, text } => html! {
            tr {
                td class="num" { (old) }
                td class="num" { (new) }
                td class="pre" { (text) }
            }
        },
        DiffRow::Removed { old, text } => html! {
            tr {
                td class="num" { (old) }
                td class="num" { }
                td class="pre" { del { (text) } }
            }
        },
        DiffRow::Added { new, text } => html! {
            tr {
                td class="num" { }
                td class="num" { (new) }
                td class="pre" { ins { (text) } }
            }
        },
        DiffRow::Folded(count) => html! {
            tr class="folded" {
                td colspan="3" { "… " (count) " unchanged lines …" }
            }
        },
    }
}

fn change_list<T: PartialEq + Clone>(
    title: &str,
    changes: &(Vec<T>, Vec<T>),
    render: impl Fn(&T) -> Markup,
) -> Markup {
    let (added, removed) = changes;

    html! {
        section class="panel" {
            h2 { (title) }
            @if added.is_empty() && removed.is_empty() {
                p { "No change." }
            } @else {
                ul {
                    @for item in added {
                        li { "added: " (render(item)) }
                    }
                    @for item in removed {
                        li { "removed: " (render(item)) }
                    }
                }
            }
        }
    }
}

pub fn diff_body(id: &str, old: &StoredRecord, new: &StoredRecord) -> Markup {
    let rows = body_rows(&old.state.content.body, &new.state.content.body);
    let fields = field_changes(old, new);
    let sources = list_changes(&old.state.sources, &new.state.sources);
    let links = list_changes(&old.state.links, &new.state.links);

    html! {
        (crumbs(
            Section::Records,
            html! {
                a href=(format!("/records/{id}")) { code { (id) } }
                " / diff"
            },
        ))
        h1 { "Difference v" (old.version) " → v" (new.version) }
        section class="panel" {
            h2 { "Fields" }
            @if fields.is_empty() {
                p { "No field changed." }
            } @else {
                table {
                    thead { tr { th { "Field" } th { "Old" } th { "New" } } }
                    tbody {
                        @for field in &fields {
                            tr { td { (field.field) } td { (field.old) } td { (field.new) } }
                        }
                    }
                }
            }
        }
        section class="panel" {
            h2 { "Body" }
            table class="diff" {
                tbody {
                    @for row in &rows {
                        (diff_row(row))
                    }
                }
            }
        }
        (change_list("Sources", &sources, source_body))
        (change_list("Links", &links, |link| html! { (link_text(link)) }))
    }
}

pub struct EditValues {
    pub kind: String,
    pub title: String,
    pub scope: String,
    pub aliases: String,
    pub valid_from: String,
    pub valid_until: String,
    pub body: String,
}

impl EditValues {
    pub fn of(record: &StoredRecord) -> EditValues {
        let content = &record.state.content;

        EditValues {
            kind: content.kind.clone(),
            title: content.title.clone(),
            scope: content.scope.clone(),
            aliases: content.aliases.join("\n"),
            valid_from: content
                .valid_from
                .map(crate::cli::output::bound_text)
                .unwrap_or_default(),
            valid_until: content
                .valid_until
                .map(crate::cli::output::bound_text)
                .unwrap_or_default(),
            body: content.body.clone(),
        }
    }
}

pub fn edit_body(
    session: &WebSession,
    id: &str,
    values: &EditValues,
    base_version: i64,
    base_fingerprint: &str,
    message: Option<&str>,
) -> Markup {
    html! {
        (crumbs(
            Section::Records,
            html! {
                a href=(format!("/records/{id}")) { code { (id) } }
                " / edit"
            },
        ))
        h1 { "Edit " (values.title) }
        @if let Some(message) = message {
            p class="error" { (message) }
        }
        section class="panel" {
            form method="post" action=(format!("/records/{id}/edit")) class="fields" {
                input type="hidden" name="csrf" value=(session.csrf);
                input type="hidden" name="base_version" value=(base_version);
                input type="hidden" name="base_fingerprint" value=(base_fingerprint);
                label { "Kind" input name="kind" value=(values.kind); }
                label { "Title" input name="title" value=(values.title); }
                label { "Repository" input name="scope" value=(values.scope); }
                label { "Aliases (one per line)" (textarea("aliases", &values.aliases, 4)) }
                label { "Valid from (YYYY-MM-DD or RFC 3339)" input name="valid_from" value=(values.valid_from); }
                label { "Valid until (YYYY-MM-DD or RFC 3339)" input name="valid_until" value=(values.valid_until); }
                label { "Body" (textarea("body", &values.body, 16)) }
                div class="submit" {
                    button type="submit" class="primary" { "Save" }
                }
            }
        }
    }
}

pub fn consolidation_list(schedules: &[ScheduleStatus], runs: &[RunSummary]) -> Markup {
    html! {
        h1 { "Consolidation" }
        section class="panel" {
            h2 { "Schedules" }
            ul {
                @for schedule in schedules {
                    li { (crate::cli::output::schedule_line(schedule)) }
                }
            }
        }
        section class="panel" {
            h2 { "Runs" }
            @if runs.is_empty() {
                p { "No runs yet." }
            } @else {
                table class="list" {
                    thead {
                        tr { th { "Run" } th { "State" } th { "Created" } th { "Changes" } th { "Gaps" } th { "Checks" } }
                    }
                    tbody {
                        @for run in runs {
                            tr {
                                td { a href=(format!("/consolidation/{}", run.run)) { (run.run) } }
                                td { (run.state.as_str()) }
                                td { (run.created_at) }
                                td { (run.changes) }
                                td { (run.gaps) }
                                td { (run.checks) }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn consolidation_report(
    report: &RunReportView,
    blocked: &std::collections::BTreeMap<i64, String>,
    csrf: &str,
) -> Markup {
    // A run that only queued checks still has something to revert: its open
    // checks are cancelled by the whole-run revert.
    let revertible = !report.changes.is_empty()
        || report
            .checks
            .iter()
            .any(|check| check.state != crate::api::JobState::Done);

    html! {
        (crumbs(Section::Consolidation, html! { "run " (report.summary.run) }))
        h1 { "Consolidation run " (report.summary.run) }
        p class="muted" {
            (report.summary.state.as_str()) " at " (report.summary.created_at) ": "
            (report.summary.changes) " changes, " (report.summary.gaps) " gaps, "
            (report.summary.checks) " checks, " (report.summary.conflicts) " conflicts"
        }
        @if !report.sweeps_unfinished.is_empty() {
            p { "unfinished sweeps: " (report.sweeps_unfinished.join(", ")) }
        }
        @if let Some(error) = &report.summary.last_error {
            p class="error" { (error) }
        }
        section class="panel" {
            div class="head" {
                h2 { "Changes" }
                @if revertible {
                    form method="post" action=(format!("/consolidation/{}/revert", report.summary.run)) {
                        input type="hidden" name="csrf" value=(csrf);
                        button type="submit" { "Revert the whole run" }
                    }
                }
            }
            @if report.changes.is_empty() {
                p { "No changes." }
            } @else {
                table {
                    thead {
                        tr { th { "Change" } th { "Record" } th { "Version" } th { "Operations" } th { "Revert" } }
                    }
                    tbody {
                        @for change in &report.changes {
                            tr {
                                td { (change.seq) }
                                td {
                                    a href=(format!("/records/{}", change.record)) { (change.title) }
                                    " "
                                    code { (change.record) }
                                }
                                td {
                                    @match change.from_version {
                                        Some(from) => {
                                            a href=(format!("/records/{}/diff?from={}&to={}", change.record, from, change.to_version)) {
                                                "v" (from) "→v" (change.to_version)
                                            }
                                        }
                                        None => { "new v" (change.to_version) }
                                    }
                                }
                                td {
                                    @for operation in &change.operations {
                                        div {
                                            strong { (operation.op) }
                                            ": " (operation.reason)
                                            @if !operation.evidence.is_empty() {
                                                " [" (operation.evidence.join("; ")) "]"
                                            }
                                        }
                                    }
                                }
                                td {
                                    @if let Some(reverted) = &change.reverted {
                                        "reverted at " (reverted.at) " by " (reverted.by)
                                    } @else if let Some(reason) = blocked.get(&change.seq) {
                                        (reason)
                                    } @else {
                                        form method="post"
                                            action=(format!("/consolidation/{}/changes/{}/revert", report.summary.run, change.seq)) {
                                            input type="hidden" name="csrf" value=(csrf);
                                            button type="submit" { "Revert this change" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        @if !report.gaps.is_empty() {
            section class="panel" {
                h2 { "Knowledge gaps" }
                ul {
                    @for gap in &report.gaps {
                        li { (gap.query) " (" (crate::cli::output::gap_scope(gap)) ")" }
                    }
                }
            }
        }
        @if !report.checks.is_empty() {
            section class="panel" {
                h2 { "Checks" }
                ul {
                    @for check in &report.checks {
                        li {
                            "job " (check.job) " record " code { (check.record) } " " code { (check.repo) } ": "
                            (crate::cli::output::check_state(check))
                        }
                    }
                }
            }
        }
        @if !report.conflicts.is_empty() {
            section class="panel" {
                h2 { "Conflicts" }
                ul {
                    @for conflict in &report.conflicts { li { (conflict) } }
                }
            }
        }
        @if !report.notes.is_empty() {
            section class="panel" {
                h2 { "Notes" }
                ul {
                    @for note in &report.notes { li { (note) } }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Change, RecordContent, RecordState};

    #[test]
    fn stylesheet_is_small_and_self_contained() {
        assert!(STYLE.len() < 8192, "STYLE is {} bytes", STYLE.len());
        for forbidden in ["url(", "@import", "@font-face", "links-", "<"] {
            assert!(
                !STYLE.contains(forbidden),
                "STYLE contains {forbidden:?}: {STYLE}"
            );
        }
    }

    #[test]
    fn stylesheet_keeps_whitespace_focus_and_narrow_layout() {
        for needed in [
            "td.pre { white-space: pre-wrap; overflow-wrap: anywhere; }",
            ":focus-visible { outline: 2px solid #2563eb;",
            "@media (max-width: 1100px) { .detail { grid-template-columns: minmax(0, 1fr); } }",
            // Without a width share, auto layout starves the cut Title/Snippet cells.
            "td[title] { max-width: 0; width: 40%;",
        ] {
            assert!(STYLE.contains(needed), "STYLE is missing {needed:?}");
        }
        assert!(!STYLE.contains("outline: none"), "{STYLE}");
        assert!(!STYLE.contains("outline: 0"), "{STYLE}");
    }

    #[test]
    fn a_run_with_only_open_checks_offers_the_whole_run_revert() {
        let now: jiff::Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
        let check = |state| crate::api::CheckView {
            job: 5,
            record: "0123456789".to_string(),
            repo: "github.com/acme/api".to_string(),
            state,
            step: "gather".to_string(),
            outcome: None,
            commit: None,
            reason: None,
            last_error: None,
        };
        let report = |checks| RunReportView {
            summary: crate::api::RunSummary {
                run: 3,
                trigger: "manual".to_string(),
                state: crate::api::JobState::Done,
                created_at: now,
                applied_at: Some(now),
                finished_at: Some(now),
                changes: 0,
                reverted: 0,
                gaps: 0,
                checks: 1,
                conflicts: 0,
                last_error: None,
            },
            inputs: Default::default(),
            sweeps_unfinished: Vec::new(),
            changes: Vec::new(),
            gaps: Vec::new(),
            checks,
            conflicts: Vec::new(),
            notes: Vec::new(),
            invalid: 0,
        };
        let blocked = std::collections::BTreeMap::new();

        let open = consolidation_report(
            &report(vec![check(crate::api::JobState::Pending)]),
            &blocked,
            "token",
        )
        .into_string();
        let finished = consolidation_report(
            &report(vec![check(crate::api::JobState::Done)]),
            &blocked,
            "token",
        )
        .into_string();

        assert!(open.contains("/consolidation/3/revert"), "{open}");
        assert!(!finished.contains("/consolidation/3/revert"), "{finished}");
    }

    #[test]
    fn correction_form_binds_lines_and_fingerprint_to_one_state() {
        let now: jiff::Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
        let record = StoredRecord {
            id: "0123456789".to_string(),
            version: 3,
            current_version: 3,
            state: RecordState {
                content: RecordContent {
                    kind: "fact".to_string(),
                    title: "Title".to_string(),
                    body: "one\n<b>&\"\nthree".to_string(),
                    aliases: Vec::new(),
                    scope: "global".to_string(),
                    valid_from: None,
                    valid_until: None,
                },
                status: Status::Unverified,
                sources: Vec::new(),
                links: Vec::new(),
            },
            created_at: now,
            updated_at: now,
            change: Change {
                action: Action::Add,
                device: None,
                restored_from: None,
            },
        };

        let html = correction_form(&record, "csrf-value").0;

        assert_eq!(html.matches("name=\"line\"").count(), 3);
        assert!(html.contains("&lt;b&gt;&amp;&quot;"), "{html}");
        assert!(html.contains("name=\"base_version\" value=\"3\""), "{html}");
        assert!(html.contains("name=\"title\" value=\"1\""), "{html}");
        assert!(
            html.contains(&format!(
                "name=\"base_fingerprint\" value=\"{}\"",
                state_fingerprint(&record.state)
            )),
            "{html}"
        );
    }
}
