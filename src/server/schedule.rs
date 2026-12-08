//! The server's schedule task: consolidation slots on the queue, and export
//! slots as a supervised child process (D19).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::config::{Every, ScheduleSettings};
use crate::model;
use crate::server::{AppState, run_store};
use crate::store::consolidation::Trigger;

pub const EXPORT_TIMEOUT_SECS: u64 = 900;

static URL_CREDENTIALS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)[^/\s@]+@")
        .expect("the URL userinfo pattern compiles")
});

/// A schedule message can carry git diagnostics with a token from a remote URL
/// or a helper. The whole userinfo goes first, before `redact_secrets` turns a
/// URL password into a marker with a space in it.
pub fn clean_message(text: &str) -> String {
    let without_credentials = URL_CREDENTIALS
        .replace_all(text, "$1[redacted]@")
        .into_owned();
    let redacted = crate::collect::privacy::redact_secrets(&without_credentials);
    let cleaned: String = redacted
        .chars()
        .filter(|character| !character.is_control())
        .collect();

    cleaned.chars().take(500).collect()
}

pub fn run_export(
    exe: &Path,
    db: &Path,
    dir: &Path,
    push: bool,
    timeout_secs: u64,
) -> Result<String, String> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let mut command = Command::new(exe);
    command
        .arg("export")
        .arg(dir)
        .args(push.then_some("--push"))
        .arg("--db")
        .arg(db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::providers::cli::isolate(&mut command);
    command.process_group(0);
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(std::io::Error::last_os_error());
            }

            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|error| format!("cannot run ck export: {error}"))?;
    let finished = crate::providers::cli::supervise(child, "", timeout_secs)?;
    if finished.status.success() {
        let lines: Vec<String> = String::from_utf8_lossy(&finished.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();

        return Ok(clean_message(&lines.join("; ")));
    }
    let stderr = String::from_utf8_lossy(&finished.stderr);
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("ck export failed")
        .trim_start_matches("ck: ");

    Err(clean_message(line))
}

fn every_of(settings: &ScheduleSettings, name: &str) -> Option<Every> {
    match name {
        "consolidation" => settings.consolidation.clone(),
        _ => settings.export.clone(),
    }
}

pub fn spawn_scheduler(
    state: AppState,
    db: PathBuf,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let settings = Arc::clone(&state.schedules);
        let _ = run_store(&state, move |store| {
            store.prepare_schedules(&settings, model::now())
        })
        .await;
        let running = Arc::new(AtomicBool::new(false));

        loop {
            let now = model::now();
            let due = run_store(&state, move |store| store.due_schedules(now)).await;
            let due = match due {
                Ok(due) => due,
                Err(error) => {
                    eprintln!("ck serve: schedules: {}", error.body.message);
                    Vec::new()
                }
            };
            for name in due {
                let every = every_of(&state.schedules, &name);
                if name == "consolidation" {
                    let unused_days = state.schedules.unused_days;
                    let now = model::now();
                    let outcome = run_store(&state, move |store| {
                        store.start_consolidation(Trigger::Schedule, unused_days, now)
                    })
                    .await;
                    match outcome {
                        Ok((run, crate::store::consolidation::StartOutcome::Queued)) => {
                            let message = format!("queued run {run}");
                            let every = every.clone();
                            let _ = run_store(&state, move |store| {
                                store.schedule_ran(
                                    "consolidation",
                                    model::now(),
                                    every.as_ref(),
                                    Some(run),
                                    &message,
                                )
                            })
                            .await;
                        }
                        Ok((run, crate::store::consolidation::StartOutcome::Retried)) => {
                            let message = format!("retried run {run}");
                            let every = every.clone();
                            let _ = run_store(&state, move |store| {
                                store.schedule_ran(
                                    "consolidation",
                                    model::now(),
                                    every.as_ref(),
                                    Some(run),
                                    &message,
                                )
                            })
                            .await;
                        }
                        Ok((run, crate::store::consolidation::StartOutcome::Open)) => {
                            let state_text = run_store(&state, move |store| store.job(run))
                                .await
                                .ok()
                                .flatten()
                                .map(|job| job.state.as_str().to_string())
                                .unwrap_or_else(|| "open".to_string());
                            let message = format!("skipped: run {run} is still {state_text}");
                            let every = every.clone();
                            let _ = run_store(&state, move |store| {
                                store.schedule_ran(
                                    "consolidation",
                                    model::now(),
                                    every.as_ref(),
                                    Some(run),
                                    &message,
                                )
                            })
                            .await;
                        }
                        Err(error) => {
                            let message = format!("failed: {}", error.body.message);
                            let every = every.clone();
                            let _ = run_store(&state, move |store| {
                                store.schedule_ran(
                                    "consolidation",
                                    model::now(),
                                    every.as_ref(),
                                    None,
                                    &message,
                                )
                            })
                            .await;
                        }
                    }
                    continue;
                }

                let Some(dir) = state.schedules.export_dir.clone() else {
                    continue;
                };
                if running.swap(true, Ordering::SeqCst) {
                    continue;
                }
                let now = model::now();
                let started_every = every.clone();
                let started = run_store(&state, move |store| {
                    store.schedule_started("export", now, started_every.as_ref())
                })
                .await;
                if started.is_err() {
                    running.store(false, Ordering::SeqCst);
                    continue;
                }
                let task_state = state.clone();
                let task_db = db.clone();
                let task_every = every.clone();
                let push = state.schedules.export_push;
                let running_flag = Arc::clone(&running);
                let exe = match std::env::current_exe() {
                    Ok(exe) => exe,
                    Err(error) => {
                        eprintln!("ck serve: schedules: cannot find ck: {error}");
                        running_flag.store(false, Ordering::SeqCst);
                        continue;
                    }
                };
                tokio::task::spawn_blocking(move || {
                    let result = run_export(&exe, &task_db, &dir, push, EXPORT_TIMEOUT_SECS);
                    let runtime = tokio::runtime::Handle::current();
                    let (result, message) = match result {
                        Ok(message) => ("ok".to_string(), message),
                        Err(message) => ("failed".to_string(), message),
                    };
                    let now = model::now();
                    let every = task_every.clone();
                    let outcome = runtime.block_on(run_store(&task_state, move |store| {
                        store.schedule_finished("export", now, every.as_ref(), &result, &message)
                    }));
                    if let Err(error) = outcome {
                        eprintln!("ck serve: schedules: {}", error.body.message);
                    }
                    running_flag.store(false, Ordering::SeqCst);
                });
            }

            tokio::select! {
                _ = shutdown.changed() => break,
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    })
}

#[cfg(test)]
mod tests;
