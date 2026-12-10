mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use ck::api::{
    ClaimRequest, ClaimedStep, FailureKind, JobState, StepFailure, StepOutcome, StepResult,
    TokenUsage,
};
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
        extra_body: None,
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

struct GatherScripted {
    claims: AtomicUsize,
    submits: AtomicUsize,
    outputs: Mutex<Vec<String>>,
}

impl JobHost for GatherScripted {
    fn claim(&self, request: &ClaimRequest) -> Result<Option<ClaimedStep>, HostError> {
        assert_eq!(request.repos, vec!["github.com/acme/api".to_string()]);
        if self.claims.fetch_add(1, Ordering::SeqCst) > 0 {
            return Ok(None);
        }

        Ok(Some(ClaimedStep {
            job: 7,
            lease: "lease".to_string(),
            job_type: "repo_check".to_string(),
            step: "gather".to_string(),
            provider: ck::checks::GATHER_PROVIDER.to_string(),
            timeout_secs: 30,
            system: String::new(),
            prompt: serde_json::json!({
                "repo": "github.com/acme/api",
                "terms": ["7878"],
                "paths": ["config.toml"],
            })
            .to_string(),
        }))
    }

    fn submit(&self, job: i64, result: &StepResult) -> Result<StepOutcome, HostError> {
        assert_eq!(job, 7);
        assert_eq!(result.lease, "lease");
        self.outputs.lock().unwrap().push(result.output.clone());
        if self.submits.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(HostError::Retry("preparing".to_string()));
        }

        Ok(StepOutcome {
            job: 7,
            state: JobState::Pending,
            step: "verify".to_string(),
            message: "gathered".to_string(),
        })
    }

    fn fail(&self, _job: i64, failure: &StepFailure) -> Result<StepOutcome, HostError> {
        panic!("no failure is expected: {}", failure.error)
    }
}

#[test]
fn preparing_resends_the_gathered_evidence() {
    let root = tempfile::tempdir().unwrap();
    let (_bare, clone) = common::consolidation::git_fixture(&root.path().join("fixture"));
    let host = GatherScripted {
        claims: AtomicUsize::new(0),
        submits: AtomicUsize::new(0),
        outputs: Mutex::new(Vec::new()),
    };
    let options = WorkerOptions {
        follow: false,
        poll: Duration::from_millis(10),
        job_dir: None,
        checks: vec![ck::checks::CheckRepo {
            identity: "github.com/acme/api".to_string(),
            dir: clone,
        }],
        stop: Arc::new(AtomicBool::new(false)),
    };
    let mut reports = Vec::new();

    let summary = run_worker(&host, &[], &options, &mut |line| reports.push(line)).unwrap();

    assert_eq!(summary.steps, 1);
    assert_eq!(host.claims.load(Ordering::SeqCst), 2);
    let outputs = host.outputs.lock().unwrap();
    assert_eq!(outputs.len(), 2, "{reports:?}");
    assert_eq!(outputs[0], outputs[1]);
    assert!(outputs[0].contains("7878"), "{}", outputs[0]);
}

/// Hands out one scripted step per claim, setting the fake provider's raw
/// answer for it first, and records every report.
struct Recording<'a> {
    fake: &'a FakeProvider,
    script: Vec<(u16, String)>,
    claims: AtomicUsize,
    results: Mutex<Vec<StepResult>>,
    failures: Mutex<Vec<StepFailure>>,
}

impl JobHost for Recording<'_> {
    fn claim(&self, _request: &ClaimRequest) -> Result<Option<ClaimedStep>, HostError> {
        let claim = self.claims.fetch_add(1, Ordering::SeqCst);
        let Some(answer) = self.script.get(claim) else {
            return Ok(None);
        };
        self.fake.set_status(Some(answer.clone()));

        Ok(Some(ClaimedStep {
            job: claim as i64 + 1,
            lease: format!("lease-{claim}"),
            job_type: "extraction".to_string(),
            step: "extract".to_string(),
            provider: "fake".to_string(),
            timeout_secs: 30,
            system: "system".to_string(),
            prompt: "hello".to_string(),
        }))
    }

    fn submit(&self, job: i64, result: &StepResult) -> Result<StepOutcome, HostError> {
        self.results.lock().unwrap().push(result.clone());

        Ok(StepOutcome {
            job,
            state: JobState::Done,
            step: "extract".to_string(),
            message: "done".to_string(),
        })
    }

    fn fail(&self, job: i64, failure: &StepFailure) -> Result<StepOutcome, HostError> {
        self.failures.lock().unwrap().push(failure.clone());

        Ok(StepOutcome {
            job,
            state: JobState::Failed,
            step: "extract".to_string(),
            message: "failed".to_string(),
        })
    }
}

fn raw_answer(content: &str, finish_reason: &str) -> String {
    serde_json::json!({
        "choices": [{"message": {"content": content}, "finish_reason": finish_reason}],
        "usage": {"prompt_tokens": 1000, "prompt_cache_hit_tokens": 600, "completion_tokens": 200},
    })
    .to_string()
}

#[test]
fn worker_forwards_usage_kind_and_answered() {
    let fake = FakeProvider::start();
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
        extra_body: None,
    };
    let host = Recording {
        fake: &fake,
        script: vec![
            (200, raw_answer("{}", "stop")),
            (
                402,
                r#"{"error":{"message":"Insufficient Balance"}}"#.to_string(),
            ),
            (200, raw_answer("{\"summary\": \"cut", "length")),
            (200, raw_answer(&"x".repeat(1_100_000), "stop")),
        ],
        claims: AtomicUsize::new(0),
        results: Mutex::new(Vec::new()),
        failures: Mutex::new(Vec::new()),
    };
    let options = WorkerOptions {
        follow: false,
        poll: Duration::from_millis(10),
        job_dir: None,
        checks: Vec::new(),
        stop: Arc::new(AtomicBool::new(false)),
    };
    let counts = Some(TokenUsage {
        input_tokens: 1000,
        cached_input_tokens: 600,
        output_tokens: 200,
    });

    let summary = run_worker(&host, &[provider], &options, &mut |_| {}).unwrap();

    assert_eq!(summary.steps, 4);
    let results = host.results.lock().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].usage, counts);
    assert_eq!(results[0].answered, Some(true));
    let failures = host.failures.lock().unwrap();
    assert_eq!(failures.len(), 3);
    assert_eq!(failures[0].kind, Some(FailureKind::OutOfCredit));
    assert_eq!(failures[0].answered, Some(false));
    assert_eq!(failures[1].kind, Some(FailureKind::Truncated));
    assert_eq!(failures[1].usage, counts);
    assert_eq!(failures[1].answered, Some(true));
    assert!(
        failures[2].error.contains("larger than 1 MiB"),
        "{}",
        failures[2].error
    );
    assert_eq!(failures[2].usage, counts);
    assert_eq!(failures[2].answered, Some(true));
    assert_eq!(failures[2].kind, None);
}
