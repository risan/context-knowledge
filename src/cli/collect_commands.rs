use std::io::{IsTerminal, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::api::CollectRunReport;
use crate::cli::{Failure, client_from_env};
use crate::client::Client;
use crate::collect::{self, RunOptions, RunSummary};
use crate::config::{self, LocalPaths, LocalPathsInput};
use crate::model::{self, Harness};
use crate::setup;

pub(crate) fn local_paths() -> Result<LocalPaths, Failure> {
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
        crate::collect::progress::Progress::stderr(),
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

pub fn setup(server: Option<String>) -> Result<(), Failure> {
    let paths = local_paths()?;
    let (server, token) = credentials(server)?;
    let client = Client::new(server.clone(), token.clone());
    let status = client
        .status()
        .map_err(|error| crate::cli::client_failure(error, client.base_url()))?;
    println!("server: {server} (device {})", status.device);

    save_credentials(&paths, &server, &token)?;

    let state_path = paths.state_dir.join("collect.db");
    let mut state = collect::state::CollectState::open(&state_path).map_err(Failure::error)?;
    let existing = state.setup_at();
    let setup_at = state.record_setup(model::now()).map_err(Failure::error)?;
    let kept = if existing.is_some() { " (kept)" } else { "" };
    println!("setup time: {setup_at}{kept}");

    update_instruction(
        Harness::Claude,
        &paths.claude_instructions,
        paths.home.join(".claude").is_dir(),
    )?;
    update_instruction(
        Harness::Codex,
        &paths.codex_instructions,
        paths.home.join(".codex").is_dir(),
    )?;
    update_instruction(
        Harness::Omp,
        &paths.omp_instructions,
        paths.home.join(".omp").join("agent").is_dir(),
    )?;
    let opencode_installed = paths
        .opencode_instructions
        .parent()
        .is_some_and(Path::is_dir)
        || paths.opencode_db.parent().is_some_and(Path::is_dir);
    update_instruction(
        Harness::Opencode,
        &paths.opencode_instructions,
        opencode_installed,
    )?;
    update_instruction(
        Harness::Agy,
        &paths.agy_instructions,
        paths.agy_root.is_dir(),
    )?;

    install_timer(&paths)?;

    Ok(())
}

fn credentials(server: Option<String>) -> Result<(String, String), Failure> {
    match server {
        Some(url) => {
            if !url.starts_with("http://") {
                return Err(Failure::error(format!(
                    "server URL must start with http:// (got {url})"
                )));
            }
            let server = url.trim_end_matches('/').to_string();
            let token = if std::io::stdin().is_terminal() {
                rpassword::prompt_password("device token: ").map_err(|error| {
                    Failure::error(format!("cannot read the device token: {error}"))
                })?
            } else {
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|error| {
                        Failure::error(format!("cannot read the device token: {error}"))
                    })?;
                text.lines().next().unwrap_or_default().to_string()
            };
            if token.is_empty() {
                return Err(Failure::error("no device token given; pipe it on stdin"));
            }

            Ok((server, token))
        }
        None => {
            let config = load_client_config()?;

            Ok((config.server, config.token))
        }
    }
}

fn load_client_config() -> Result<config::ClientConfig, Failure> {
    let config_path = std::env::var_os("CK_CONFIG").map(std::path::PathBuf::from);
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    let ck_server = std::env::var("CK_SERVER").ok();
    let ck_token = std::env::var("CK_TOKEN").ok();

    config::load_client_config(config::ClientConfigInput {
        config_path: config_path.as_deref(),
        xdg_config_home: xdg_config_home.as_deref(),
        home: home.as_deref(),
        ck_server: ck_server.as_deref(),
        ck_token: ck_token.as_deref(),
    })
    .map_err(Failure::error)
}

fn save_credentials(paths: &LocalPaths, server: &str, token: &str) -> Result<(), Failure> {
    let path = &paths.client_config;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(Failure::error(format!(
                "cannot read client config {}: {error}",
                path.display()
            )));
        }
    };
    let mut document: toml_edit::DocumentMut = text.parse().map_err(|error| {
        Failure::error(format!("invalid client config {}: {error}", path.display()))
    })?;
    let same_server = document.get("server").and_then(|item| item.as_str()) == Some(server);
    let same_token = document.get("token").and_then(|item| item.as_str()) == Some(token);
    if same_server && same_token {
        println!("config: unchanged");
        if let Ok(metadata) = std::fs::metadata(path)
            && metadata.permissions().mode() & 0o077 != 0
        {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(
                |error| {
                    Failure::error(format!(
                        "cannot set the permissions of {}: {error}",
                        path.display()
                    ))
                },
            )?;
            println!("config: permissions set to 0600");
        }
    } else {
        document["server"] = toml_edit::value(server);
        document["token"] = toml_edit::value(token);
        setup::write_file(path, &document.to_string(), Some(0o600))
            .map_err(|error| Failure::error(format!("cannot write {}: {error}", path.display())))?;
        println!("config: saved {}", path.display());
    }

    Ok(())
}

fn update_instruction(harness: Harness, path: &Path, installed: bool) -> Result<(), Failure> {
    if !installed {
        println!("{}: not installed; skipped", harness.as_str());

        return Ok(());
    }
    let original = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(Failure::error(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    let had_markers = original.contains("<!-- ck:begin -->");
    match setup::upsert_block(&original) {
        Ok(Some(updated)) => {
            setup::write_file(path, &updated, None).map_err(|error| {
                Failure::error(format!("cannot write {}: {error}", path.display()))
            })?;
            println!(
                "{}: block {} in {}",
                harness.as_str(),
                if had_markers { "updated" } else { "added" },
                path.display()
            );
        }
        Ok(None) => {
            println!(
                "{}: block unchanged in {}",
                harness.as_str(),
                path.display()
            );
        }
        Err(error) => {
            return Err(Failure::error(format!(
                "cannot update {}: {error}",
                path.display()
            )));
        }
    }

    Ok(())
}

fn install_timer(paths: &LocalPaths) -> Result<(), Failure> {
    let executable = std::env::current_exe()
        .map_err(|error| Failure::error(format!("cannot find the ck executable: {error}")))?;
    let environment = [
        ("CK_CONFIG", paths.client_config.display().to_string()),
        ("XDG_CONFIG_HOME", paths.config_home.display().to_string()),
        ("XDG_DATA_HOME", paths.data_home.display().to_string()),
        ("XDG_STATE_HOME", paths.state_home.display().to_string()),
    ];
    let units = setup::unit_files(&executable, &environment).map_err(Failure::error)?;
    let mut changed = false;
    for (name, text) in &units {
        let path = paths.unit_dir.join(name);
        let current = std::fs::read_to_string(&path).ok();
        if current.as_deref() != Some(text.as_str()) {
            setup::write_file(&path, text, None).map_err(|error| {
                Failure::error(format!("cannot write {}: {error}", path.display()))
            })?;
            changed = true;
        }
    }
    if changed {
        run_systemctl(&["--user", "daemon-reload"])?;
    }
    run_systemctl(&["--user", "enable", "--now", "ck-collect.timer"])?;
    println!("timer: ck-collect.timer enabled (every 15 minutes)");

    Ok(())
}

fn run_systemctl(args: &[&str]) -> Result<(), Failure> {
    let output = std::process::Command::new("systemctl")
        .args(args)
        .output()
        .map_err(|error| Failure::error(format!("cannot run systemctl: {error}")))?;
    if !output.status.success() {
        return Err(Failure::error(format!(
            "cannot enable the collection timer: systemctl {} exited with {}: {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(())
}
