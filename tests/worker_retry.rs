mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use ck::api::{ClaimRequest, ClaimedStep, JobState, StepFailure, StepOutcome, StepResult};
use ck::config::{ProviderConfig, ProviderKind};
use ck::worker::{HostError, JobHost, WorkerOptions, run_worker};
use common::provider::FakeProvider;

struct Scripted {
    claims: AtomicUsize,
    submits: AtomicUsize,
    messages: Mutex<Vec<String>>,
}

impl JobHost for Scripted {
    fn claim(&self, _request: &ClaimRequest) -> Result<Option<ClaimedStep>, HostError> {
        let claim = self.claims.fetch_add(1, Ordering::SeqCst);
        match claim {
            0 => {
                self.messages.lock().unwrap().push("preparing".to_string());

                Err(HostError::Retry("preparing".to_string()))
            }
            1 => Ok(Some(ClaimedStep {
                job: 1,
                lease: "lease".to_string(),
                job_type: "extraction".to_string(),
                step: "extract".to_string(),
                provider: "fake".to_string(),
                timeout_secs: 30,
                system: "system".to_string(),
                prompt: "hello".to_string(),
            })),
            _ => Ok(None),
        }
    }

    fn submit(&self, _job: i64, result: &StepResult) -> Result<StepOutcome, HostError> {
        let submit = self.submits.fetch_add(1, Ordering::SeqCst);
        assert_eq!(result.lease, "lease");
        assert_eq!(result.output, "{}");
        if submit == 0 {
            self.messages.lock().unwrap().push("preparing".to_string());

            return Err(HostError::Retry("preparing".to_string()));
        }

        Ok(StepOutcome {
            job: 1,
            state: JobState::Done,
            step: "extract".to_string(),
            message: "done".to_string(),
        })
    }

    fn fail(&self, _job: i64, _failure: &StepFailure) -> Result<StepOutcome, HostError> {
        panic!("no failure is expected")
    }
}

#[test]
fn preparing_is_retried_for_claims_and_submits() {
    let fake = FakeProvider::start();
    fake.on("hello", "{}");
    let provider = ProviderConfig {
        name: "fake".to_string(),
        kind: ProviderKind::Deepseek,
        model: "deepseek-flash".to_string(),
        base_url: Some(fake.url()),
        api_key: Some("sk-test-0123456789abcdefghij".to_string()),
        json_mode: false,
        max_output_tokens: None,
        max_input_chars: 150_000,
        command: None,
        effort: None,
        home: None,
    };
    let host = Scripted {
        claims: AtomicUsize::new(0),
        submits: AtomicUsize::new(0),
        messages: Mutex::new(Vec::new()),
    };
    let options = WorkerOptions {
        follow: false,
        poll: Duration::from_millis(10),
        job_dir: None,
        checks: Vec::new(),
        stop: Arc::new(AtomicBool::new(false)),
    };
    let mut reports = Vec::new();

    let summary = run_worker(&host, &[provider], &options, &mut |line| reports.push(line)).unwrap();

    assert_eq!(summary.steps, 1);
    assert_eq!(host.claims.load(Ordering::SeqCst), 3);
    assert_eq!(host.submits.load(Ordering::SeqCst), 2);
    assert_eq!(host.messages.lock().unwrap().len(), 2);
    assert!(
        reports.iter().any(|line| line.contains("preparing")),
        "{reports:?}"
    );
}
