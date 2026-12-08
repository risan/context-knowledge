use crate::api::RevertRequest;
use crate::cli::output;
use crate::cli::{Failure, client_failure};
use crate::client::Client;

pub fn start(client: &Client) -> Result<(), Failure> {
    let response = client
        .start_consolidation()
        .map_err(|error| client_failure(error, client.base_url()))?;
    match response.outcome.as_str() {
        "queued" => println!(
            "run {} queued; a worker runs it (ck consolidate report {})",
            response.run.run, response.run.run
        ),
        "retried" => println!("run {} retried", response.run.run),
        _ => println!(
            "run {} is already {}",
            response.run.run,
            response.run.state.as_str()
        ),
    }

    Ok(())
}

pub fn report(client: &Client, run: Option<i64>, json: bool) -> Result<(), Failure> {
    let report = match run {
        Some(run) => client
            .consolidation_run(run)
            .map_err(|error| client_failure(error, client.base_url()))?,
        None => {
            let list = client
                .consolidation_runs()
                .map_err(|error| client_failure(error, client.base_url()))?;
            let Some(latest) = list.runs.first() else {
                return Err(Failure::not_found("no consolidation run yet"));
            };
            client
                .consolidation_run(latest.run)
                .map_err(|error| client_failure(error, client.base_url()))?
        }
    };
    if json {
        println!("{}", serde_json::to_string(&report).expect("a JSON report"));

        return Ok(());
    }
    print!("{}", output::report_text(&report));

    Ok(())
}

pub fn revert(client: &Client, run: i64, change: Option<i64>) -> Result<(), Failure> {
    let password = crate::cli::write_commands::prompt_owner_password("consolidate revert")?;
    let response = client
        .revert_consolidation(
            run,
            &RevertRequest {
                owner_password: Some(password),
                change,
            },
        )
        .map_err(|error| client_failure(error, client.base_url()))?;
    for entry in &response.reverted {
        println!(
            "reverted {} to version {} (change {})",
            entry.record, entry.version, entry.seq
        );
    }
    for entry in &response.refused {
        eprintln!(
            "refused change {} {}: {}",
            entry.seq, entry.record, entry.reason
        );
    }
    if !response.refused.is_empty() {
        return Err(Failure::error("some changes could not be reverted"));
    }

    Ok(())
}
