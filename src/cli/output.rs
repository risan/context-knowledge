use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::api::{
    ChangeView, CheckView, CollectionStatus, ConsolidationStatus, Direction, EmbeddingStatus,
    GapView, JobsStatus, ProcessStatus, RecordView, RelatedItem, RunReportView, ScheduleStatus,
    SearchHit, StatusResponse, UsageStatus,
};
use crate::model::{Author, Source, Status};

fn timestamp_text(timestamp: Timestamp) -> String {
    timestamp.to_string()
}

pub(crate) fn bound_text(timestamp: Timestamp) -> String {
    let zoned = timestamp.to_zoned_datetime(TimeZone::UTC);
    if zoned.hour() == 0
        && zoned.minute() == 0
        && zoned.second() == 0
        && zoned.subsec_nanosecond() == 0
    {
        zoned.date().to_string()
    } else {
        timestamp_text(timestamp)
    }
}

pub fn window_text(from: Option<Timestamp>, until: Option<Timestamp>) -> Option<String> {
    if from.is_none() && until.is_none() {
        return None;
    }

    let from = from.map(bound_text).unwrap_or_default();
    let until = until.map(bound_text).unwrap_or_default();

    Some(format!("{from}..{until}"))
}

pub fn status_label(status: Status, from: Option<Timestamp>, until: Option<Timestamp>) -> String {
    match window_text(from, until) {
        Some(window) => format!("[{} valid {window}]", status.as_str()),
        None => format!("[{}]", status.as_str()),
    }
}

pub fn search_line(hit: &SearchHit) -> String {
    let mut line = format!(
        "{} {} {} {}",
        hit.id,
        status_label(hit.status, hit.valid_from, hit.valid_until),
        hit.scope,
        hit.title
    );
    if !hit.snippet.is_empty() {
        line.push_str(&format!(" — {}", hit.snippet));
    }

    line
}

pub fn record_line(view: &RecordView, changed: bool) -> String {
    let mut line = format!(
        "{} v{} {} {} {}",
        view.id,
        view.version,
        status_label(view.status, view.valid_from, view.valid_until),
        view.scope,
        view.title
    );
    if !changed {
        line.push_str(" (unchanged)");
    }

    line
}

pub fn related_line(item: &RelatedItem) -> String {
    let arrow = match item.direction {
        Direction::Out => "->",
        Direction::In => "<-",
    };

    format!(
        "{arrow} {} {} {} {} {}",
        item.link_type,
        item.id,
        status_label(item.status, item.valid_from, item.valid_until),
        item.scope,
        item.title
    )
}

fn author_text(author: Author) -> &'static str {
    match author {
        Author::User => "user",
        Author::Assistant => "assistant",
        Author::Tool => "tool",
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn source_lines(source: &Source) -> Vec<String> {
    match source {
        Source::Client { device, added_at } => {
            vec![format!(
                "client {device}, added {}",
                timestamp_text(*added_at)
            )]
        }
        Source::Owner { note, added_at } => {
            let line = format!("owner, added {}", timestamp_text(*added_at));
            match note {
                Some(note) => vec![format!("{line}: {note}")],
                None => vec![line],
            }
        }
        Source::Session {
            harness,
            session,
            quotes,
            added_at,
        } => {
            let mut lines = vec![format!(
                "session {harness}/{session}, added {}",
                timestamp_text(*added_at)
            )];
            for quote in quotes {
                let at = quote
                    .at
                    .map(timestamp_text)
                    .unwrap_or_else(|| "unknown time".to_string());
                lines.push(format!(
                    "  > [{} {at}] {}",
                    author_text(quote.author),
                    collapse_whitespace(&quote.text)
                ));
            }

            lines
        }
        Source::RepoCheck {
            repo,
            commit,
            paths,
            result,
            added_at,
        } => vec![format!(
            "repo check {repo} at {commit}: {result} (paths: {}), added {}",
            paths.join(", "),
            timestamp_text(*added_at)
        )],
    }
}

fn push_sources(text: &mut String, sources: &[Source], heading_indent: &str) {
    if sources.is_empty() {
        text.push_str(&format!("{heading_indent}sources: none\n"));

        return;
    }

    text.push_str(&format!("{heading_indent}sources:\n"));
    let indent = format!("{heading_indent}  ");
    for source in sources {
        for (index, line) in source_lines(source).into_iter().enumerate() {
            if index == 0 {
                text.push_str(&format!("{indent}- {line}\n"));
            } else {
                text.push_str(&format!("{indent}{line}\n"));
            }
        }
    }
}

pub fn record_text(view: &RecordView) -> String {
    let mut text = String::new();
    let mut header = format!(
        "{} v{} {}",
        view.id,
        view.version,
        status_label(view.status, view.valid_from, view.valid_until)
    );
    if view.version < view.current_version {
        header.push_str(&format!(" (current: v{})", view.current_version));
    }
    text.push_str(&header);
    text.push('\n');
    text.push_str(&format!("title: {}\n", view.title));
    text.push_str(&format!("kind: {}\n", view.kind));
    text.push_str(&format!("scope: {}\n", view.scope));
    if !view.aliases.is_empty() {
        text.push_str(&format!("aliases: {}\n", view.aliases.join(", ")));
    }
    if let Some(window) = window_text(view.valid_from, view.valid_until) {
        text.push_str(&format!("valid: {window}\n"));
    }
    let device = view
        .updated_by
        .device
        .clone()
        .unwrap_or_else(|| "server".to_string());
    let action = match (
        view.updated_by.action.as_str(),
        view.updated_by.restored_from,
    ) {
        ("restore", Some(version)) => format!("restore from v{version}"),
        (action, _) => action.to_string(),
    };
    text.push_str(&format!(
        "updated: {} by {device} ({action})\n",
        timestamp_text(view.updated_at)
    ));
    text.push_str(&format!("created: {}\n", timestamp_text(view.created_at)));
    if !view.body.is_empty() {
        text.push('\n');
        text.push_str(&view.body);
        text.push('\n');
    }
    push_sources(&mut text, &view.sources, "");
    if !view.links.is_empty() {
        text.push_str("links:\n");
        for link in &view.links {
            text.push_str(&format!(
                "  - {} -> {} [{}] {}\n",
                link.link_type,
                link.target,
                link.status.as_str(),
                link.title
            ));
        }
    }
    if view.status == Status::Conflict {
        if view.conflict_with.is_empty() {
            text.push_str("conflict with: no linked record\n");
        } else {
            text.push_str("conflict with:\n");
        }
        for side in &view.conflict_with {
            text.push_str(&format!(
                "  - {} v{} {} {} {}\n",
                side.id,
                side.version,
                status_label(side.status, side.valid_from, side.valid_until),
                side.scope,
                side.title
            ));
            for line in side.body.lines() {
                text.push_str(&format!("    {line}\n"));
            }
            push_sources(&mut text, &side.sources, "    ");
        }
    }

    text
}

pub fn status_text(server: &str, status: &StatusResponse, client_version: &str) -> String {
    let counts = &status.records;

    format!(
        "server: {server} (reachable)\n\
         server version: {}\n\
         client version: {client_version}\n\
         device: {}\n\
         records: {} total; unverified {}, confirmed {}, outdated {}, conflict {}, archived {}",
        status.server_version,
        status.device,
        counts.total,
        counts.unverified,
        counts.confirmed,
        counts.outdated,
        counts.conflict,
        counts.archived
    )
}

pub fn embedding_text(status: &EmbeddingStatus) -> String {
    let mut text = format!(
        "embedding: {} {}; {} indexed, {} pending",
        status.model,
        status.state.as_str(),
        status.indexed,
        status.pending
    );
    match status.state {
        crate::api::EmbeddingState::Missing => {
            text.push_str(" — run ck model install on the server host");
        }
        crate::api::EmbeddingState::Failed => {
            if let Some(error) = &status.error {
                text.push_str(&format!(": {error}"));
            }
        }
        _ => {}
    }

    text
}

pub fn usage_text(status: &UsageStatus) -> String {
    let mut text = String::new();
    if status.most_used.is_empty() {
        text.push_str("most used: none yet\n");
    } else {
        text.push_str("most used:\n");
        for item in &status.most_used {
            let last = item
                .last_used_at
                .map(|at| at.to_string())
                .unwrap_or_else(|| "-".to_string());
            text.push_str(&format!(
                "  {} {} — {} search, {} get, {} related; last {}\n",
                item.id, item.title, item.search_hits, item.gets, item.related_hits, last
            ));
        }
    }
    if status.unused.is_empty() {
        text.push_str("unused: none\n");
    } else {
        text.push_str("unused:\n");
        for item in &status.unused {
            match item.last_used_at {
                Some(at) => text.push_str(&format!(
                    "  {} {} — last used {}\n",
                    item.id, item.title, at
                )),
                None => text.push_str(&format!(
                    "  {} {} — never used, added {}\n",
                    item.id, item.title, item.created_at
                )),
            }
        }
    }
    if status.zero_result_queries.is_empty() {
        text.push_str("zero-result searches: none\n");
    } else {
        text.push_str("zero-result searches:\n");
        for entry in &status.zero_result_queries {
            // An all-repos search from inside a repo still carries that repo.
            let mut scope = match &entry.repo {
                _ if entry.all_repos => "all repos".to_string(),
                Some(repo) => format!("in {repo}"),
                None => "global only".to_string(),
            };
            if entry.history {
                scope.push_str(" with history");
            }
            text.push_str(&format!(
                "  \"{}\" {} by {} at {}\n",
                entry.query, scope, entry.device, entry.at
            ));
        }
    }

    text
}

pub fn process_text(status: &ProcessStatus) -> String {
    let mib = status.rss_bytes as f64 / (1024.0 * 1024.0);
    let peak = status.peak_rss_bytes as f64 / (1024.0 * 1024.0);

    format!("server memory: {mib:.1} MB resident, peak {peak:.1} MB")
}

fn job_identity(job: &crate::api::JobView) -> String {
    if let Some(record) = &job.record {
        return format!("record {record}");
    }
    let harness = job
        .harness
        .map(|harness| harness.as_str().to_string())
        .unwrap_or_else(|| "-".to_string());
    let session = job.session.clone().unwrap_or_else(|| "-".to_string());

    format!("{harness} {session}")
}

pub fn jobs_text(status: &JobsStatus) -> String {
    let counts = &status.counts;
    let mut text = format!(
        "jobs: {} pending, {} running, {} failed, {} done; {} sessions settling\n",
        counts.pending, counts.running, counts.failed, counts.done, status.waiting_sessions
    );
    text.push_str(&format!(
        "findings: {} accepted, {} rejected (quote not found), {} invalid\n",
        status.findings.accepted, status.findings.rejected, status.findings.invalid
    ));
    text.push_str(&format!(
        "tokens: {} input ({} cached), {} output\n",
        status.tokens.input_tokens, status.tokens.cached_input_tokens, status.tokens.output_tokens
    ));
    if status.waiting_for_earlier > 0 {
        text.push_str(&format!(
            "waiting for an earlier session: {} jobs\n",
            status.waiting_for_earlier
        ));
    }
    if status.skipped_subagent_jobs > 0 {
        text.push_str(&format!(
            "skipped sub-agent sessions: {} jobs\n",
            status.skipped_subagent_jobs
        ));
    }
    for pause in &status.paused_providers {
        text.push_str(&format!(
            "provider {} paused: out of credit or usage limit; next try at {}\n",
            pause.provider, pause.next_try_at
        ));
    }
    for job in &status.failed {
        let mut line = format!(
            "  failed {} {} {}: {} (attempts {}; ",
            job.id,
            job.job_type,
            job_identity(job),
            job.last_error.clone().unwrap_or_default(),
            job.attempts
        );
        match job.retry_at {
            Some(retry_at) => line.push_str(&format!("retry at {retry_at})")),
            None => line.push_str(&format!("ck jobs retry {})", job.id)),
        }
        text.push_str(&line);
        text.push('\n');
    }
    for job in &status.running {
        text.push_str(&format!(
            "  running {} {} {} {} on {} ({})\n",
            job.id,
            job.job_type,
            job_identity(job),
            job.step,
            job.worker.clone().unwrap_or_else(|| "-".to_string()),
            job.provider.clone().unwrap_or_else(|| "-".to_string())
        ));
    }
    for job in &status.pending {
        let mut line = format!(
            "  pending {} {} {} {} since {}",
            job.id,
            job.job_type,
            job_identity(job),
            job.step,
            job.created_at
        );
        if let Some(route) = &job.route {
            line.push_str(&format!(" (provider {route})"));
        }
        text.push_str(&line);
        text.push('\n');
    }

    text
}

pub fn collection_text(status: &CollectionStatus, now: Timestamp) -> String {
    let counts = &status.sessions;
    let mut text = format!(
        "sessions: {} total; claude {}, codex {}, omp {}, opencode {}, agy {}\n",
        counts.total, counts.claude, counts.codex, counts.omp, counts.opencode, counts.agy
    );
    if status.runs.is_empty() {
        text.push_str("collect: no runs yet\n");

        return text;
    }

    for run in &status.runs {
        let report = &run.report;
        let sessions: i64 = report
            .harnesses
            .iter()
            .map(|harness| harness.sessions)
            .sum();
        let turns: i64 = report.harnesses.iter().map(|harness| harness.turns).sum();
        let next_run = match report.next_run_at {
            Some(next) => {
                let mut next_run = format!("next run {next}");
                if now.as_second() > next.as_second() + 300 {
                    next_run.push_str(" (overdue)");
                }

                next_run
            }
            None => "next run not scheduled".to_string(),
        };

        text.push_str(&format!(
            "collect {}: last run {} {}, {sessions} sessions, {turns} turns; {next_run}\n",
            run.device,
            report.finished_at,
            report.result.as_str()
        ));
        for harness in &report.harnesses {
            if harness.unknown_format > 0 {
                text.push_str(&format!(
                    "  unknown format: {} {} sessions\n",
                    harness.harness.as_str(),
                    harness.unknown_format
                ));
            }
        }
        for error in report.errors.iter().take(3) {
            text.push_str(&format!("  error: {error}\n"));
        }
    }

    text
}

pub fn schedule_line(schedule: &ScheduleStatus) -> String {
    if schedule.state == "not_configured" {
        return format!(
            "schedule {}: not configured (set [export] dir in server.toml)",
            schedule.name
        );
    }
    if schedule.state == "off" || schedule.every.is_none() {
        return format!("schedule {}: off", schedule.name);
    }
    let every = schedule.every.clone().unwrap_or_default();
    let last = match (
        schedule.last_run,
        schedule.last_finished_at.or(schedule.last_started_at),
    ) {
        (Some(run), Some(at)) => format!(
            "last run {run} {} at {at}",
            schedule
                .last_result
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        ),
        (Some(run), None) => format!(
            "last run {run} {}",
            schedule
                .last_result
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        ),
        (None, Some(at)) => format!(
            "last run {} at {at}",
            schedule
                .last_result
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        ),
        (None, None) => "last run none".to_string(),
    };
    let message = schedule
        .last_message
        .as_ref()
        .map(|message| format!(" ({message})"))
        .unwrap_or_default();
    let next = schedule
        .next_at
        .map(|next| format!("; next at {next}"))
        .unwrap_or_default();

    format!(
        "schedule {}: every {every}; {last}{message}{next}",
        schedule.name
    )
}

pub fn schedules_text(schedules: &[ScheduleStatus]) -> String {
    let mut text = String::new();
    for schedule in schedules {
        text.push_str(&schedule_line(schedule));
        text.push('\n');
    }

    text
}

pub fn change_line(change: &ChangeView) -> String {
    let version = match change.from_version {
        Some(from) => format!("v{from}→v{}", change.to_version),
        None => format!("new v{}", change.to_version),
    };
    let operations: Vec<String> = change
        .operations
        .iter()
        .map(|operation| {
            let evidence = if operation.evidence.is_empty() {
                String::new()
            } else {
                format!(" [{}]", operation.evidence.join("; "))
            };
            format!("{}: {}{evidence}", operation.op, operation.reason)
        })
        .collect();
    let mut line = format!(
        "change {} {} {:?} {version}: {}",
        change.seq,
        change.record,
        change.title,
        operations.join(", ")
    );
    if let Some(reverted) = &change.reverted {
        line.push_str(&format!(" (reverted at {})", reverted.at));
    }

    line
}

pub fn gap_scope(gap: &GapView) -> String {
    if gap.all_repos {
        return "all repos".to_string();
    }

    gap.repo.clone().unwrap_or_else(|| "global".to_string())
}

/// A check's outcome once it finished; a failed check names its step and error.
pub fn check_state(check: &CheckView) -> String {
    if let Some(outcome) = &check.outcome {
        return outcome.clone();
    }
    if check.state == crate::api::JobState::Failed {
        return match &check.last_error {
            Some(error) => format!("failed at {}: {error}", check.step),
            None => format!("failed at {}", check.step),
        };
    }

    check.step.clone()
}

pub fn consolidation_text(status: &ConsolidationStatus) -> String {
    let Some(run) = &status.last_run else {
        return "consolidation: no runs yet\n".to_string();
    };
    let mut text = format!(
        "consolidation: run {} {} at {}: {} changes, {} gaps, {} checks\n",
        run.run,
        run.state.as_str(),
        run.created_at,
        run.changes,
        run.gaps,
        run.checks
    );
    for change in &status.changes {
        text.push_str("  ");
        text.push_str(&change_line(change));
        text.push('\n');
    }
    if status.more_changes {
        text.push_str("  … more changes in ck consolidate report\n");
    }
    for gap in &status.gaps {
        text.push_str(&format!("  gap {:?} ({})\n", gap.query, gap_scope(gap)));
    }
    for check in &status.waiting_checks {
        text.push_str(&format!(
            "  check job {} record {} waiting for a worker with {}\n",
            check.job, check.record, check.repo
        ));
    }

    text
}

pub fn report_text(report: &RunReportView) -> String {
    let mut text = format!(
        "run {} {} at {}: {} changes, {} gaps, {} checks, {} conflicts\n",
        report.summary.run,
        report.summary.state.as_str(),
        report.summary.created_at,
        report.summary.changes,
        report.summary.gaps,
        report.summary.checks,
        report.summary.conflicts
    );
    if !report.sweeps_unfinished.is_empty() {
        text.push_str(&format!(
            "unfinished sweeps: {}\n",
            report.sweeps_unfinished.join(", ")
        ));
    }
    for change in &report.changes {
        text.push_str(&change_line(change));
        text.push('\n');
    }
    for gap in &report.gaps {
        text.push_str(&format!("gap {:?} ({})\n", gap.query, gap_scope(gap)));
    }
    for check in &report.checks {
        text.push_str(&format!(
            "check job {} record {} {}\n",
            check.job,
            check.record,
            check_state(check)
        ));
    }
    for conflict in &report.conflicts {
        text.push_str(&format!("conflict: {conflict}\n"));
    }
    for note in &report.notes {
        text.push_str(&format!("note: {note}\n"));
    }
    if report.invalid > 0 {
        text.push_str(&format!("invalid: {} answers\n", report.invalid));
    }

    text
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::*;
    use crate::api::{
        CollectRunReport, CollectRunView, CollectionStatus, ConflictSide, Direction,
        HarnessRunReport, LinkView, RecordCounts, RecordView, RelatedItem, RunResult, SearchHit,
        SessionCounts, SkipCounts, StatusResponse, UpdatedBy,
    };
    use crate::model::{Author, Quote, Source, Status};

    fn ts(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn a_failed_check_shows_its_step_and_error() {
        let mut check = crate::api::CheckView {
            job: 4,
            record: "aaaaaaaaaa".to_string(),
            repo: "github.com/acme/api".to_string(),
            state: crate::api::JobState::Failed,
            step: "gather".to_string(),
            outcome: None,
            commit: None,
            reason: Some("a config claim".to_string()),
            last_error: Some("no configured checkout for repo github.com/acme/api".to_string()),
        };
        assert_eq!(
            check_state(&check),
            "failed at gather: no configured checkout for repo github.com/acme/api"
        );

        check.state = crate::api::JobState::Pending;
        check.last_error = None;
        assert_eq!(check_state(&check), "gather");

        check.state = crate::api::JobState::Done;
        check.outcome = Some("supported".to_string());
        assert_eq!(check_state(&check), "supported");
    }

    #[test]
    fn zero_result_scope_names_all_repos_first() {
        let entry =
            |repo: Option<&str>, all_repos: bool, history: bool| crate::api::ZeroResultQuery {
                query: "zzqqxx".to_string(),
                repo: repo.map(str::to_string),
                all_repos,
                history,
                device: "laptop".to_string(),
                at: ts("2026-12-08T00:00:00Z"),
            };
        let status = UsageStatus {
            most_used: Vec::new(),
            unused: Vec::new(),
            zero_result_queries: vec![
                entry(Some("github.com/acme/widgets"), false, false),
                entry(Some("github.com/acme/widgets"), true, false),
                entry(None, true, true),
                entry(None, false, false),
            ],
        };

        let text = usage_text(&status);

        assert!(
            text.contains("\"zzqqxx\" in github.com/acme/widgets by laptop"),
            "{text}"
        );
        assert_eq!(
            text.matches("\"zzqqxx\" all repos by laptop").count(),
            1,
            "{text}"
        );
        assert!(
            text.contains("\"zzqqxx\" all repos with history by laptop"),
            "{text}"
        );
        assert!(text.contains("\"zzqqxx\" global only by laptop"), "{text}");
    }

    fn hit() -> SearchHit {
        SearchHit {
            id: "abcdefghjk".to_string(),
            version: 1,
            status: Status::Unverified,
            scope: "global".to_string(),
            kind: "fact".to_string(),
            title: "Deploy policy".to_string(),
            snippet: "deploys weekly".to_string(),
            match_kind: crate::api::MatchKind::Keyword,
            valid_from: None,
            valid_until: None,
        }
    }

    fn related(direction: Direction) -> RelatedItem {
        RelatedItem {
            direction,
            link_type: "consumes".to_string(),
            id: "0123456789".to_string(),
            title: "Other".to_string(),
            status: Status::Unverified,
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn view() -> RecordView {
        RecordView {
            id: "abcdefghjk".to_string(),
            version: 2,
            current_version: 2,
            kind: "fact".to_string(),
            title: "Deploy policy".to_string(),
            body: "line one\nline two".to_string(),
            aliases: vec!["deploy".to_string(), "policy".to_string()],
            scope: "global".to_string(),
            status: Status::Confirmed,
            valid_from: Some(ts("2026-12-01T00:00:00Z")),
            valid_until: Some(ts("2026-12-20T00:00:00Z")),
            sources: vec![
                Source::Client {
                    device: "laptop".to_string(),
                    added_at: ts("2026-12-01T10:00:00Z"),
                },
                Source::Owner {
                    note: Some("checked".to_string()),
                    added_at: ts("2026-12-02T10:00:00Z"),
                },
                Source::Session {
                    harness: "claude".to_string(),
                    session: "ses_1".to_string(),
                    quotes: vec![Quote {
                        author: Author::User,
                        at: Some(ts("2026-12-01T09:00:00Z")),
                        text: "the  quote\nsaid".to_string(),
                    }],
                    added_at: ts("2026-12-03T10:00:00Z"),
                },
                Source::RepoCheck {
                    repo: "github.com/a/b".to_string(),
                    commit: "abc1234".to_string(),
                    paths: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
                    result: "pass".to_string(),
                    added_at: ts("2026-12-04T10:00:00Z"),
                },
            ],
            links: vec![LinkView {
                link_type: "consumes".to_string(),
                target: "0123456789".to_string(),
                title: "Other".to_string(),
                status: Status::Confirmed,
            }],
            conflict_with: Vec::new(),
            created_at: ts("2026-12-01T08:00:00Z"),
            updated_at: ts("2026-12-02T10:00:00Z"),
            updated_by: UpdatedBy {
                device: Some("laptop".to_string()),
                action: "edit".to_string(),
                restored_from: None,
            },
        }
    }

    #[test]
    fn window_text_forms() {
        let from = ts("2026-12-01T00:00:00Z");
        let until = ts("2026-12-20T00:00:00Z");

        assert_eq!(window_text(None, None), None);
        assert_eq!(
            window_text(Some(from), Some(until)).as_deref(),
            Some("2026-12-01..2026-12-20")
        );
        assert_eq!(
            window_text(Some(from), None).as_deref(),
            Some("2026-12-01..")
        );
        assert_eq!(
            window_text(None, Some(until)).as_deref(),
            Some("..2026-12-20")
        );
        assert_eq!(
            window_text(Some(ts("2026-12-01T10:30:00Z")), None).as_deref(),
            Some("2026-12-01T10:30:00Z..")
        );
    }

    #[test]
    fn status_label_with_and_without_window() {
        assert_eq!(status_label(Status::Confirmed, None, None), "[confirmed]");
        assert_eq!(
            status_label(
                Status::Confirmed,
                Some(ts("2026-12-01T00:00:00Z")),
                Some(ts("2026-12-20T00:00:00Z"))
            ),
            "[confirmed valid 2026-12-01..2026-12-20]"
        );
    }

    #[test]
    fn search_line_format() {
        assert_eq!(
            search_line(&hit()),
            "abcdefghjk [unverified] global Deploy policy — deploys weekly"
        );
    }

    #[test]
    fn related_line_format() {
        assert_eq!(
            related_line(&related(Direction::Out)),
            "-> consumes 0123456789 [unverified] global Other"
        );
        assert_eq!(
            related_line(&related(Direction::In)),
            "<- consumes 0123456789 [unverified] global Other"
        );
    }

    #[test]
    fn record_text_lists_sections_in_order() {
        let text = record_text(&view());
        let lines: Vec<&str> = text.lines().collect();

        assert_eq!(
            lines[0],
            "abcdefghjk v2 [confirmed valid 2026-12-01..2026-12-20]"
        );
        assert!(text.contains("title: Deploy policy"));
        assert!(text.contains("kind: fact"));
        assert!(text.contains("scope: global"));
        assert!(text.contains("aliases: deploy, policy"));
        assert!(text.contains("valid: 2026-12-01..2026-12-20"));
        assert!(text.contains("updated: 2026-12-02T10:00:00Z by laptop (edit)"));
        assert!(text.contains("created: 2026-12-01T08:00:00Z"));
        assert!(text.contains("line one\nline two"));
        assert!(text.contains("sources:\n"));
        assert!(text.contains("  - client laptop, added 2026-12-01T10:00:00Z"));
        assert!(text.contains("  - owner, added 2026-12-02T10:00:00Z: checked"));
        assert!(text.contains("  - session claude/ses_1, added 2026-12-03T10:00:00Z"));
        assert!(text.contains("    > [user 2026-12-01T09:00:00Z] the quote said"));
        assert!(text.contains(
            "  - repo check github.com/a/b at abc1234: pass (paths: src/a.rs, src/b.rs), added 2026-12-04T10:00:00Z"
        ));
        assert!(text.contains("links:\n"));
        assert!(text.contains("  - consumes -> 0123456789 [confirmed] Other"));

        let order = [
            "title:", "kind:", "scope:", "aliases:", "valid:", "updated:", "created:", "sources:",
            "links:",
        ];
        let mut last = 0;
        for header in order {
            let position = text.find(header).unwrap_or_else(|| panic!("{header}"));
            assert!(position >= last, "{header} out of order");
            last = position;
        }
    }

    #[test]
    fn record_text_shows_conflict_sides() {
        let mut view = view();
        view.status = Status::Conflict;
        view.conflict_with = vec![ConflictSide {
            id: "zzzzzzzzzz".to_string(),
            version: 1,
            title: "Old claim".to_string(),
            body: "the other side".to_string(),
            status: Status::Conflict,
            scope: "global".to_string(),
            valid_from: Some(ts("2026-11-01T00:00:00Z")),
            valid_until: Some(ts("2026-11-30T00:00:00Z")),
            sources: vec![Source::Client {
                device: "seed".to_string(),
                added_at: ts("2026-11-01T00:00:00Z"),
            }],
        }];

        let text = record_text(&view);

        assert!(text.contains("conflict with:"));
        assert!(text.contains(
            "  - zzzzzzzzzz v1 [conflict valid 2026-11-01..2026-11-30] global Old claim"
        ));
        assert!(text.contains("    the other side"));
        assert!(text.contains("    sources:"));
        assert!(text.contains("      - client seed, added 2026-11-01T00:00:00Z"));
    }

    #[test]
    fn record_text_names_empty_sources_and_conflict_sides_on_one_line() {
        let mut view = view();
        view.sources = Vec::new();
        view.status = Status::Conflict;
        view.conflict_with = Vec::new();

        let text = record_text(&view);

        assert!(text.contains("\nsources: none\n"), "{text}");
        assert!(
            text.contains("\nconflict with: no linked record\n"),
            "{text}"
        );
    }

    #[test]
    fn status_text_lists_server_and_counts() {
        let response = StatusResponse {
            server_version: "0.1.0".to_string(),
            device: "laptop".to_string(),
            records: RecordCounts {
                total: 4,
                unverified: 1,
                confirmed: 2,
                outdated: 1,
                conflict: 0,
                archived: 0,
            },
            collection: CollectionStatus::default(),
            jobs: JobsStatus::default(),
            embedding: None,
            usage: None,
            process: None,
            schedules: Vec::new(),
            consolidation: None,
        };

        let text = status_text("http://127.0.0.1:7878", &response, "0.1.0");

        assert_eq!(
            text.lines().next(),
            Some("server: http://127.0.0.1:7878 (reachable)")
        );
        assert!(text.contains("server version: 0.1.0"));
        assert!(text.contains("client version: 0.1.0"));
        assert!(text.contains("device: laptop"));
        assert!(text.contains(
            "records: 4 total; unverified 1, confirmed 2, outdated 1, conflict 0, archived 0"
        ));
    }

    fn harness_report(
        harness: crate::model::Harness,
        sessions: i64,
        turns: i64,
        unknown_format: i64,
    ) -> HarnessRunReport {
        HarnessRunReport {
            harness,
            installed: true,
            sessions,
            turns,
            malformed: 0,
            unknown_format,
            error: None,
        }
    }

    fn run(
        device: &str,
        finished_at: &str,
        result: RunResult,
        next_run_at: Option<&str>,
        harnesses: Vec<HarnessRunReport>,
        errors: Vec<&str>,
    ) -> CollectRunView {
        CollectRunView {
            device: device.to_string(),
            received_at: ts("2026-12-08T10:02:00Z"),
            report: CollectRunReport {
                started_at: ts("2026-12-08T10:00:00Z"),
                finished_at: ts(finished_at),
                history: false,
                result,
                harnesses,
                skipped: SkipCounts::default(),
                unknown_format_sessions: Vec::new(),
                errors: errors.into_iter().map(str::to_string).collect(),
                next_run_at: next_run_at.map(ts),
            },
        }
    }

    fn job_view(id: i64, state: &str) -> crate::api::JobView {
        crate::api::JobView {
            record: None,
            id,
            job_type: "extraction".to_string(),
            state: crate::api::JobState::parse(state).unwrap(),
            step: if state == "running" {
                "extract"
            } else {
                "judge"
            }
            .to_string(),
            harness: Some(crate::model::Harness::Claude),
            session: Some(format!("s{id}")),
            from_turn: Some(0),
            to_turn: Some(4),
            attempts: 2,
            failures: 1,
            last_error: Some("provider fake: HTTP 503".to_string()),
            retry_at: Some(ts("2026-12-08T10:15:00Z")),
            worker: Some("@server".to_string()),
            provider: Some("fake".to_string()),
            route: None,
            created_at: ts("2026-12-08T10:00:00Z"),
            updated_at: ts("2026-12-08T10:02:00Z"),
            finished_at: None,
        }
    }

    #[test]
    fn jobs_text_lists_failed_running_and_pending() {
        let mut failed_retry = job_view(7, "failed");
        failed_retry.attempts = 2;
        let mut failed_manual = job_view(8, "failed");
        failed_manual.attempts = 1;
        failed_manual.retry_at = None;
        failed_manual.harness = Some(crate::model::Harness::Codex);
        failed_manual.last_error = Some("timeout".to_string());
        let running = job_view(9, "running");
        let mut pending = job_view(10, "pending");
        pending.harness = Some(crate::model::Harness::Omp);
        pending.route = Some("claude".to_string());
        let status = JobsStatus {
            counts: crate::api::JobCounts {
                pending: 1,
                running: 1,
                failed: 2,
                done: 4,
            },
            waiting_sessions: 2,
            findings: crate::api::FindingCounts {
                accepted: 3,
                rejected: 2,
                invalid: 1,
            },
            failure_events: 0,
            tokens: crate::api::TokenUsage {
                input_tokens: 3000,
                cached_input_tokens: 1800,
                output_tokens: 600,
            },
            paused_providers: Vec::new(),
            waiting_for_earlier: 0,
            skipped_subagent_jobs: 0,
            pending: vec![pending],
            running: vec![running],
            failed: vec![failed_retry, failed_manual],
        };

        let text = jobs_text(&status);

        assert_eq!(
            text,
            "jobs: 1 pending, 1 running, 2 failed, 4 done; 2 sessions settling\n\
             findings: 3 accepted, 2 rejected (quote not found), 1 invalid\n\
             tokens: 3000 input (1800 cached), 600 output\n\
             \x20 failed 7 extraction claude s7: provider fake: HTTP 503 (attempts 2; retry at 2026-12-08T10:15:00Z)\n\
             \x20 failed 8 extraction codex s8: timeout (attempts 1; ck jobs retry 8)\n\
             \x20 running 9 extraction claude s9 extract on @server (fake)\n\
             \x20 pending 10 extraction omp s10 judge since 2026-12-08T10:00:00Z (provider claude)\n"
        );
    }

    #[test]
    fn jobs_text_prints_zero_token_totals() {
        let text = jobs_text(&JobsStatus::default());

        assert_eq!(
            text,
            "jobs: 0 pending, 0 running, 0 failed, 0 done; 0 sessions settling\n\
             findings: 0 accepted, 0 rejected (quote not found), 0 invalid\n\
             tokens: 0 input (0 cached), 0 output\n"
        );
    }

    #[test]
    fn jobs_text_prints_the_skipped_line() {
        let status = JobsStatus {
            skipped_subagent_jobs: 3,
            ..JobsStatus::default()
        };

        let text = jobs_text(&status);

        assert!(
            text.ends_with(
                "tokens: 0 input (0 cached), 0 output\n\
                 skipped sub-agent sessions: 3 jobs\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn jobs_text_prints_a_pause_line() {
        let status = JobsStatus {
            paused_providers: vec![crate::api::ProviderPauseView {
                provider: "fake".to_string(),
                reason: "out_of_credit".to_string(),
                since: "2026-12-09T10:00:00Z".parse().unwrap(),
                next_try_at: "2026-12-09T10:05:00Z".parse().unwrap(),
            }],
            ..JobsStatus::default()
        };

        let text = jobs_text(&status);

        assert!(
            text.ends_with(
                "tokens: 0 input (0 cached), 0 output\n\
                 provider fake paused: out of credit or usage limit; next try at 2026-12-09T10:05:00Z\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn jobs_text_prints_the_waiting_line() {
        let status = JobsStatus {
            waiting_for_earlier: 1,
            ..JobsStatus::default()
        };

        let text = jobs_text(&status);

        assert!(
            text.ends_with(
                "tokens: 0 input (0 cached), 0 output\n\
                 waiting for an earlier session: 1 jobs\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn collection_text_lists_sessions_and_runs() {
        let status = CollectionStatus {
            sessions: SessionCounts {
                total: 3,
                claude: 2,
                codex: 1,
                omp: 0,
                opencode: 0,
                agy: 0,
            },
            runs: vec![run(
                "laptop",
                "2026-12-08T10:01:00Z",
                RunResult::Partial,
                Some("2026-12-08T10:15:00Z"),
                vec![
                    harness_report(crate::model::Harness::Claude, 2, 7, 1),
                    harness_report(crate::model::Harness::Codex, 1, 2, 0),
                ],
                vec!["claude s9: bad record"],
            )],
        };

        let text = collection_text(&status, ts("2026-12-08T10:20:01Z"));

        assert_eq!(
            text,
            "sessions: 3 total; claude 2, codex 1, omp 0, opencode 0, agy 0\n\
             collect laptop: last run 2026-12-08T10:01:00Z partial, 3 sessions, 9 turns; \
             next run 2026-12-08T10:15:00Z (overdue)\n\
             \x20 unknown format: claude 1 sessions\n\
             \x20 error: claude s9: bad record\n"
        );
    }

    #[test]
    fn collection_text_marks_overdue_and_unscheduled() {
        let next = "2026-12-08T10:15:00Z";
        let status = |now: &str, next_run_at: Option<&str>| {
            collection_text(
                &CollectionStatus {
                    sessions: SessionCounts::default(),
                    runs: vec![run(
                        "laptop",
                        "2026-12-08T10:01:00Z",
                        RunResult::Ok,
                        next_run_at,
                        vec![harness_report(crate::model::Harness::Claude, 0, 0, 0)],
                        Vec::new(),
                    )],
                },
                ts(now),
            )
        };

        assert!(status("2026-12-08T10:21:00Z", Some(next)).contains(" (overdue)"));
        assert!(!status("2026-12-08T10:19:00Z", Some(next)).contains(" (overdue)"));
        assert!(status("2026-12-08T10:21:00Z", None).contains("next run not scheduled"));
    }

    #[test]
    fn collection_text_without_runs() {
        let text = collection_text(&CollectionStatus::default(), ts("2026-12-08T10:00:00Z"));

        assert_eq!(
            text,
            "sessions: 0 total; claude 0, codex 0, omp 0, opencode 0, agy 0\ncollect: no runs yet\n"
        );
    }
}
