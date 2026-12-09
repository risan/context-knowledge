use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::api::{
    ClaimRequest, ClaimedStep, JobState, ProviderOffer, StepFailure, StepOutcome, StepResult,
};
use crate::client::{Client, ClientError};
use crate::config::ProviderConfig;
use crate::extract::MAX_STEP_OUTPUT;
use crate::providers::run_step;

#[derive(Debug)]
pub enum HostError {
    LeaseLost(String),
    Retry(String),
    Failed(String),
}

pub trait JobHost {
    fn claim(&self, request: &ClaimRequest) -> Result<Option<ClaimedStep>, HostError>;
    fn submit(&self, job: i64, result: &StepResult) -> Result<StepOutcome, HostError>;
    fn fail(&self, job: i64, failure: &StepFailure) -> Result<StepOutcome, HostError>;
}

fn host_error(error: ClientError, server: &str) -> HostError {
    match error {
        ClientError::Conflict { message, .. } => HostError::LeaseLost(message),
        ClientError::Preparing(message) => HostError::Retry(message),
        other => HostError::Failed(crate::cli::client_failure(other, server).message),
    }
}

impl JobHost for Client {
    fn claim(&self, request: &ClaimRequest) -> Result<Option<ClaimedStep>, HostError> {
        self.claim_step(request)
            .map(|response| response.step)
            .map_err(|error| host_error(error, self.base_url()))
    }

    fn submit(&self, job: i64, result: &StepResult) -> Result<StepOutcome, HostError> {
        self.submit_step(job, result)
            .map_err(|error| host_error(error, self.base_url()))
    }

    fn fail(&self, job: i64, failure: &StepFailure) -> Result<StepOutcome, HostError> {
        self.fail_step(job, failure)
            .map_err(|error| host_error(error, self.base_url()))
    }
}

pub struct WorkerOptions {
    pub follow: bool,
    pub poll: Duration,
    pub job_dir: Option<PathBuf>,
    pub checks: Vec<crate::checks::CheckRepo>,
    pub stop: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkerSummary {
    pub steps: i64,
    pub done: i64,
    pub failed: i64,
}

fn sleep_until_poll(poll: Duration, stop: &AtomicBool) {
    let deadline = Instant::now() + poll;
    while Instant::now() < deadline {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(200)));
    }
}

fn count(summary: &mut WorkerSummary, outcome: &StepOutcome) {
    match outcome.state {
        JobState::Done => summary.done += 1,
        JobState::Failed => summary.failed += 1,
        _ => {}
    }
}

pub fn run_worker(
    host: &dyn JobHost,
    providers: &[ProviderConfig],
    options: &WorkerOptions,
    report: &mut dyn FnMut(String),
) -> Result<WorkerSummary, String> {
    let offers: Vec<ProviderOffer> = providers
        .iter()
        .map(|provider| ProviderOffer {
            name: provider.name.clone(),
            max_input_chars: provider.max_input_chars,
        })
        .collect();
    let request = ClaimRequest {
        providers: offers,
        repos: options
            .checks
            .iter()
            .map(|check| check.identity.clone())
            .collect(),
    };
    let mut summary = WorkerSummary::default();

    loop {
        if options.stop.load(Ordering::SeqCst) {
            return Ok(summary);
        }
        let step = match host.claim(&request) {
            Ok(Some(step)) => step,
            Ok(None) => {
                if !options.follow {
                    return Ok(summary);
                }
                sleep_until_poll(options.poll, &options.stop);
                continue;
            }
            Err(HostError::LeaseLost(message)) => {
                report(format!("job: result discarded: {message}"));
                continue;
            }
            Err(HostError::Retry(message)) => {
                report(message);
                sleep_until_poll(options.poll, &options.stop);
                continue;
            }
            Err(HostError::Failed(message)) => {
                if !options.follow {
                    return Err(message);
                }
                report(message);
                sleep_until_poll(options.poll, &options.stop);
                continue;
            }
        };
        summary.steps += 1;

        if step.provider == crate::checks::GATHER_PROVIDER {
            let repo = options.checks.iter().find(|check| {
                match serde_json::from_str::<crate::checks::RepoCheckSpec>(&step.prompt) {
                    Ok(spec) => check.identity == spec.repo,
                    Err(_) => false,
                }
            });
            let outcome = match repo {
                None => host.fail(
                    step.job,
                    &StepFailure {
                        lease: step.lease.clone(),
                        error: match serde_json::from_str::<crate::checks::RepoCheckSpec>(
                            &step.prompt,
                        ) {
                            Ok(spec) => format!("no configured checkout for repo {}", spec.repo),
                            Err(error) => format!("invalid repo check spec: {error}"),
                        },
                        usage: None,
                        kind: None,
                        answered: None,
                    },
                ),
                Some(repo) => {
                    match serde_json::from_str::<crate::checks::RepoCheckSpec>(&step.prompt) {
                        Err(error) => host.fail(
                            step.job,
                            &StepFailure {
                                lease: step.lease.clone(),
                                error: format!("invalid repo check spec: {error}"),
                                usage: None,
                                kind: None,
                                answered: None,
                            },
                        ),
                        Ok(spec) => match crate::checks::gather(repo, &spec, step.timeout_secs) {
                            Ok(evidence) => {
                                let output = serde_json::to_string(&evidence)
                                    .unwrap_or_else(|error| format!("{{\"error\":\"{error}\"}}"));
                                let result = StepResult {
                                    lease: step.lease.clone(),
                                    output,
                                    usage: None,
                                    answered: None,
                                };
                                // A server still preparing applied nothing: send the
                                // same evidence again instead of gathering it again.
                                loop {
                                    match host.submit(step.job, &result) {
                                        Err(HostError::Retry(message))
                                            if !options.stop.load(Ordering::SeqCst) =>
                                        {
                                            report(message);
                                            sleep_until_poll(options.poll, &options.stop);
                                            continue;
                                        }
                                        other => break other,
                                    }
                                }
                            }
                            Err(error) => host.fail(
                                step.job,
                                &StepFailure {
                                    lease: step.lease.clone(),
                                    error: error.chars().take(2_000).collect(),
                                    usage: None,
                                    kind: None,
                                    answered: None,
                                },
                            ),
                        },
                    }
                }
            };
            match outcome {
                Ok(outcome) => {
                    report(format!(
                        "job {} {}: {}",
                        step.job, step.step, outcome.message
                    ));
                    count(&mut summary, &outcome);
                }
                Err(HostError::LeaseLost(message)) => {
                    report(format!("job {}: result discarded: {message}", step.job));
                }
                Err(HostError::Retry(message)) => {
                    report(message);
                    sleep_until_poll(options.poll, &options.stop);
                }
                Err(HostError::Failed(message)) => {
                    if !options.follow {
                        return Err(message);
                    }
                    report(message);
                    sleep_until_poll(options.poll, &options.stop);
                }
            }
            continue;
        }

        let outcome = match providers
            .iter()
            .find(|provider| provider.name == step.provider)
        {
            None => host.fail(
                step.job,
                &StepFailure {
                    lease: step.lease.clone(),
                    error: format!(
                        "provider {} is not configured on this worker",
                        step.provider
                    ),
                    usage: None,
                    kind: None,
                    answered: None,
                },
            ),
            Some(provider) => {
                let reply = run_step(provider, &step, options.job_dir.as_deref());
                match reply.result {
                    Ok(output) if output.len() > MAX_STEP_OUTPUT => host.fail(
                        step.job,
                        &StepFailure {
                            lease: step.lease.clone(),
                            error: "model output is larger than 1 MiB".to_string(),
                            usage: reply.usage,
                            kind: None,
                            answered: reply.answered,
                        },
                    ),
                    Ok(output) => {
                        let result = StepResult {
                            lease: step.lease.clone(),
                            output,
                            usage: reply.usage,
                            answered: reply.answered,
                        };
                        loop {
                            match host.submit(step.job, &result) {
                                Err(HostError::Retry(message))
                                    if !options.stop.load(Ordering::SeqCst) =>
                                {
                                    report(message);
                                    sleep_until_poll(options.poll, &options.stop);
                                    continue;
                                }
                                other => break other,
                            }
                        }
                    }
                    Err(error) => host.fail(
                        step.job,
                        &StepFailure {
                            lease: step.lease.clone(),
                            error: error.chars().take(2_000).collect(),
                            usage: reply.usage,
                            kind: reply.kind,
                            answered: reply.answered,
                        },
                    ),
                }
            }
        };

        match outcome {
            Ok(outcome) => {
                report(format!(
                    "job {} {}: {}",
                    step.job, step.step, outcome.message
                ));
                count(&mut summary, &outcome);
            }
            Err(HostError::LeaseLost(message)) => {
                report(format!("job {}: result discarded: {message}", step.job));
            }
            Err(HostError::Retry(message)) => {
                report(message);
                sleep_until_poll(options.poll, &options.stop);
            }
            Err(HostError::Failed(message)) => {
                if !options.follow {
                    return Err(message);
                }
                report(message);
                sleep_until_poll(options.poll, &options.stop);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparing_is_a_retry() {
        match host_error(ClientError::Preparing("still embedding".to_string()), "s") {
            HostError::Retry(message) => assert_eq!(message, "still embedding"),
            other => panic!("{other:?}"),
        }
        for status in [503, 500, 400] {
            match host_error(
                ClientError::Rejected {
                    status,
                    message: "no".to_string(),
                },
                "s",
            ) {
                HostError::Failed(_) => {}
                other => panic!("{other:?}"),
            }
        }
    }
}
