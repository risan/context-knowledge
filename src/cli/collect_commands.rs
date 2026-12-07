use crate::api::CollectRunReport;
use crate::cli::{Failure, client_from_env};
use crate::collect::{self, RunOptions, RunSummary};
use crate::config::{self, LocalPaths, LocalPathsInput};
use crate::model;

fn local_paths() -> Result<LocalPaths, Failure> {
    let home = std::env::var("HOME").ok();
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();
    let xdg_state_home = std::env::var("XDG_STATE_HOME").ok();
    let ck_config = std::env::var("CK_CONFIG").ok();
    let cwd = std::env::current_dir()
        .map_err(|error| Failure::error(format!("cannot read the current directory: {error}")))?;

    LocalPaths::resolve(LocalPathsInput {
        home: home.as_deref(),
        xdg_config_home: xdg_config_home.as_deref(),
        xdg_data_home: xdg_data_home.as_deref(),
        xdg_state_home: xdg_state_home.as_deref(),
        ck_config: ck_config.as_deref(),
        cwd: &cwd,
    })
    .map_err(Failure::error)
}

pub fn local_run() -> Option<(CollectRunReport, Option<String>)> {
    let paths = local_paths().ok()?;
    let state = collect::state::CollectState::open_existing(&paths.state_dir.join("collect.db"))?;

    state.undelivered_run()
}

pub fn collect(history: bool, dry_run: bool) -> Result<(), Failure> {
    let paths = local_paths()?;
    let config =
        config::load_collect_config(&paths.client_config, &paths.home).map_err(Failure::error)?;
    let client = if dry_run {
        None
    } else {
        Some(client_from_env()?)
    };
    let summary = collect::run(
        &RunOptions { history, dry_run },
        &paths,
        &config,
        client.as_ref(),
        model::now(),
    )
    .map_err(Failure::error)?;

    print_summary(&summary, dry_run);
    if dry_run {
        return Ok(());
    }
    if let Some(aborted) = &summary.aborted {
        return Err(Failure::error(aborted.clone()));
    }
    if !summary.refused.is_empty()
        || summary
            .harnesses
            .iter()
            .any(|harness| harness.error.is_some())
    {
        return Err(Failure::error(format!(
            "{} sessions were refused or a harness failed; see ck status",
            summary.refused.len()
        )));
    }

    Ok(())
}

fn skipped_line(skipped: &crate::api::SkipCounts) -> String {
    format!(
        "skipped: {} excluded, {} own jobs, {} outside include roots, {} before setup, {} with unknown parent",
        skipped.excluded,
        skipped.own_job,
        skipped.outside_include,
        skipped.before_setup,
        skipped.unresolved_parent
    )
}

fn print_summary(summary: &RunSummary, dry_run: bool) {
    if dry_run {
        for (harness, identity, count) in &summary.would_collect {
            println!(
                "would collect {} {}: {} sessions",
                harness.as_str(),
                identity.as_deref().unwrap_or("(no repo)"),
                count
            );
        }
        println!("{}", skipped_line(&summary.skipped));
        let total: i64 = summary
            .would_collect
            .iter()
            .map(|(_, _, count)| count)
            .sum();
        println!("would collect {total} sessions; nothing uploaded");

        return;
    }

    for harness in &summary.harnesses {
        if !harness.installed {
            println!("{}: not installed", harness.harness.as_str());

            continue;
        }
        let mut line = format!(
            "{}: {} sessions, {} turns",
            harness.harness.as_str(),
            harness.sessions,
            harness.turns
        );
        if harness.malformed > 0 {
            line.push_str(&format!(
                "; {} malformed records skipped",
                harness.malformed
            ));
        }
        if harness.unknown_format > 0 {
            line.push_str(&format!(
                "; {} sessions in unknown format",
                harness.unknown_format
            ));
        }
        if let Some(error) = &harness.error {
            line.push_str(&format!("; error: {error}"));
        }
        println!("{line}");
    }
    println!("{}", skipped_line(&summary.skipped));
    println!(
        "uploaded {} sessions, {} turns",
        summary.uploaded_sessions, summary.uploaded_turns
    );
}
