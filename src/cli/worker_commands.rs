use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::cli::collect_commands::local_paths;
use crate::cli::{Failure, client_failure, client_from_env};
use crate::client::ClientError;
use crate::config;
use crate::providers;
use crate::worker::{WorkerOptions, run_worker};

pub fn worker(follow: bool) -> Result<(), Failure> {
    let client = client_from_env()?;
    let paths = local_paths()?;
    let providers = config::load_client_providers(&paths.client_config).map_err(Failure::error)?;
    let check_dirs = config::load_check_repos(&paths.client_config).map_err(Failure::error)?;
    let checks = crate::checks::resolve_check_repos(&check_dirs).map_err(Failure::error)?;
    if providers.is_empty() && checks.is_empty() {
        return Err(Failure::error(format!(
            "no providers configured; add a [providers.<name>] table or [checks] repos to {}",
            paths.client_config.display()
        )));
    }
    if !providers.is_empty() {
        for provider in &providers {
            providers::check_ready(provider).map_err(Failure::error)?;
        }
    }

    // A worker stopped mid-step leaves its lease behind; take that step back
    // now instead of waiting out the lease (twice the step timeout).
    match client.release_leases() {
        Ok(_) | Err(ClientError::NotFound(_)) => {}
        Err(error) => eprintln!(
            "warning: cannot release this device's old steps: {}",
            client_failure(error, client.base_url()).message
        ),
    }

    let stop = Arc::new(AtomicBool::new(false));
    let options = WorkerOptions {
        follow,
        poll: Duration::from_secs(15),
        job_dir: Some(paths.job_dir.clone()),
        checks,
        stop,
    };
    let mut report = |line: String| println!("{line}");
    let summary = run_worker(&client, &providers, &options, &mut report).map_err(Failure::error)?;
    println!(
        "worker: {} steps, {} jobs done, {} failed",
        summary.steps, summary.done, summary.failed
    );

    Ok(())
}

pub fn jobs_retry(id: i64) -> Result<(), Failure> {
    let client = client_from_env()?;
    match client.retry_job(id) {
        Ok(_) => {
            println!("job {id} queued");

            Ok(())
        }
        Err(ClientError::NotFound(message)) => Err(Failure::not_found(message)),
        Err(error) => Err(client_failure(error, client.base_url())),
    }
}
