use maud::{DOCTYPE, Markup, PreEscaped, html};

use crate::api::{
    Direction, MatchKind, RecordView, RelatedItem, RunReportView, RunSummary, ScheduleStatus,
    SearchHit,
};
use crate::correct::{Marks, Origin, state_fingerprint};
use crate::model::{Source, Status};
use crate::store::StoredRecord;
use crate::store::corrections::CorrectionJob;
use crate::store::web::{BrowseRow, Facets, VersionSummary};
use crate::web::Notice;
use crate::web::auth::WebSession;
use crate::web::diff::{DiffRow, body_rows, field_changes, link_text, list_changes};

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
                            a href="/consolidation" { "Consolidation" }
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

pub fn list_page(_session: &WebSession, state: &ListState<'_>) -> Markup {
    html! {
        h1 { "Records" }
        form method="get" action="/records" class="filters" {
            label {
                "Search"
                input type="search" name="q" value=(state.q.unwrap_or(""));
            }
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
        @if let Some(text) = state.keyword_only {
            p class="notice" { (text) }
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
                a href=(format!("/records/{}", item.id)) { (item.id) }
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
            label {
                input type="checkbox" name="title" value="1";
                " the title"
            }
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
            label { "What is wrong with the marked parts?" (textarea("note", "", 3)) }
            button type="submit" { "Mark inaccurate" }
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
        h1 { (view.title) }
        p {
            "ID " code { (id) } " — showing v" (view.version) " of v" (view.current_version)
        }
        p {
            (status_span(view.status)) " " (view.kind) " · " (view.scope)
            @if let Some(window) = crate::cli::output::window_text(view.valid_from, view.valid_until) {
                " · valid " (window)
            }
        }
        @if !view.aliases.is_empty() {
            p { "aliases: " (view.aliases.join(", ")) }
        }
        p {
            "Last change: " (view.updated_by.action) " by "
            (view.updated_by.device.clone().unwrap_or_else(|| "server".to_string()))
            " at " (view.updated_at)
            @if let Some(version) = view.updated_by.restored_from {
                " (restore from v" (version) ")"
            }
        }
        @if showing_old {
            div class="warning" {
                "You are viewing version " (view.version) " of " (view.current_version) "."
            }
            @if let Some(old) = page.old && old.version == view.version {
                form method="post" action=(format!("/records/{id}/restore")) {
                    input type="hidden" name="csrf" value=(session.csrf);
                    input type="hidden" name="base_version" value=(page.head.version);
                    input type="hidden" name="base_fingerprint" value=(state_fingerprint(&page.head.state));
                    input type="hidden" name="version" value=(old.version);
                    input type="hidden" name="version_fingerprint" value=(state_fingerprint(&old.state));
                    button type="submit" { "Restore this version (as a new confirmed version)" }
                }
            }
            p { a href=(format!("/records/{id}")) { "Go to the current version" } }
        }
        h2 { "Body" }
        (lines_table(&view.body))
        @if !showing_old {
            h2 { "Mark lines inaccurate" }
            (correction_form(page.head, &session.csrf))
            p { a href=(format!("/records/{id}/edit")) { "Edit this record" } }
            form method="post" action=(format!("/records/{id}/confirm")) {
                input type="hidden" name="csrf" value=(session.csrf);
                input type="hidden" name="base_version" value=(page.head.version);
                input type="hidden" name="base_fingerprint" value=(state_fingerprint(&page.head.state));
                label { "Confirm with a note (optional)" (textarea("note", "", 2)) }
                button type="submit" { "Confirm" }
            }
        }
        section id="sources" {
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
        section id="links-out" {
            h2 { "Links out" }
            ul { (related_rows(page.related, Direction::Out)) }
        }
        section id="links-in" {
            h2 { "Links in" }
            ul { (related_rows(page.related, Direction::In)) }
        }
        @if !view.conflict_with.is_empty() {
            section id="conflict" {
                h2 { "Conflict" }
                @for side in &view.conflict_with {
                    article {
                        h3 {
                            a href=(format!("/records/{}", side.id)) { (side.id) }
                            " v" (side.version) " " (status_span(side.status))
                        }
                        p { (side.title) " · " (side.scope) }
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
        section id="corrections" {
            h2 { "Corrections" }
            @if page.jobs.is_empty() {
                p { "No corrections." }
            } @else {
                @for job in page.jobs {
                    article {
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
        section id="history" {
            h2 { "History" }
            table {
                thead {
                    tr {
                        th { "Version" } th { "Time" } th { "Action" } th { "By" } th { "Status" } th { "Title" }
                    }
                }
                tbody { (version_rows(id, page.versions)) }
            }
            form method="get" action=(format!("/records/{id}/diff")) {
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

pub fn diff_body(id: &str, old: &StoredRecord, new: &StoredRecord) -> Markup {
    let rows = body_rows(&old.state.content.body, &new.state.content.body);
    let fields = field_changes(old, new);
    let sources = list_changes(&old.state.sources, &new.state.sources);
    let links = list_changes(&old.state.links, &new.state.links);

    html! {
        p { a href=(format!("/records/{id}")) { "Back to the record" } }
        h1 { "Difference v" (old.version) " → v" (new.version) }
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
        h2 { "Body" }
        table class="diff" {
            tbody {
                @for row in &rows {
                    (diff_row(row))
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
        p { a href=(format!("/records/{id}")) { "Back to the record" } }
        h1 { "Edit " (values.title) }
        @if let Some(message) = message {
            p class="error" { (message) }
        }
        form method="post" action=(format!("/records/{id}/edit")) {
            input type="hidden" name="csrf" value=(session.csrf);
            input type="hidden" name="base_version" value=(base_version);
            input type="hidden" name="base_fingerprint" value=(base_fingerprint);
            label { "Kind" input name="kind" value=(values.kind); }
            label { "Title" input name="title" value=(values.title); }
            label { "Repository" input name="scope" value=(values.scope); }
            label { "Aliases (one per line)" (textarea("aliases", &values.aliases, 4)) }
            label { "Valid from (YYYY-MM-DD or RFC 3339)" input name="valid_from" value=(values.valid_from); }
            label { "Valid until (YYYY-MM-DD or RFC 3339)" input name="valid_until" value=(values.valid_until); }
            label { "Body" (textarea("body", &values.body, 12)) }
            button type="submit" { "Save" }
        }
    }
}

pub fn consolidation_list(schedules: &[ScheduleStatus], runs: &[RunSummary]) -> Markup {
    html! {
        h1 { "Consolidation" }
        h2 { "Schedules" }
        ul {
            @for schedule in schedules {
                li { (crate::cli::output::schedule_line(schedule)) }
            }
        }
        h2 { "Runs" }
        @if runs.is_empty() {
            p { "No runs yet." }
        } @else {
            table {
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
        h1 { "Consolidation run " (report.summary.run) }
        p {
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
        h2 { "Changes" }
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
        @if revertible {
            form method="post" action=(format!("/consolidation/{}/revert", report.summary.run)) {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" { "Revert the whole run" }
            }
        }
        @if !report.gaps.is_empty() {
            h2 { "Knowledge gaps" }
            ul {
                @for gap in &report.gaps {
                    li { (gap.query) " (" (crate::cli::output::gap_scope(gap)) ")" }
                }
            }
        }
        @if !report.checks.is_empty() {
            h2 { "Checks" }
            ul {
                @for check in &report.checks {
                    li {
                        "job " (check.job) " record " (check.record) " " (check.repo) ": "
                        (crate::cli::output::check_state(check))
                    }
                }
            }
        }
        @if !report.conflicts.is_empty() {
            h2 { "Conflicts" }
            ul {
                @for conflict in &report.conflicts { li { (conflict) } }
            }
        }
        @if !report.notes.is_empty() {
            h2 { "Notes" }
            ul {
                @for note in &report.notes { li { (note) } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Change, RecordContent, RecordState};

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
