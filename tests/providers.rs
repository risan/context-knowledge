mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ck::api::{ClaimedStep, FailureKind, TokenUsage};
use ck::config::{ProviderConfig, ProviderKind};
use ck::providers::run_step;
use common::provider::{AGY_CONVERSATION, FakeProvider, StubCli};
use serde_json::json;

const KEY: &str = "sk-test-0123456789abcdefghij";

fn step() -> ClaimedStep {
    ClaimedStep {
        job: 7,
        lease: "lease".to_string(),
        job_type: "extraction".to_string(),
        step: "extract".to_string(),
        provider: "fake".to_string(),
        timeout_secs: 10,
        system: "system text".to_string(),
        prompt: "prompt text".to_string(),
    }
}

fn timed_step(timeout_secs: u64) -> ClaimedStep {
    ClaimedStep {
        timeout_secs,
        ..step()
    }
}

fn http_provider(kind: ProviderKind, fake: &FakeProvider) -> ProviderConfig {
    ProviderConfig {
        name: "fake".to_string(),
        kind,
        model: if kind == ProviderKind::Deepseek {
            "deepseek-flash".to_string()
        } else {
            "deepseek-v4.1-flash".to_string()
        },
        base_url: Some(fake.url()),
        api_key: Some(KEY.to_string()),
        json_mode: kind == ProviderKind::Deepseek,
        max_output_tokens: None,
        max_input_chars: 150_000,
        command: None,
        effort: None,
        home: None,
        extra_body: None,
    }
}

fn cli_provider(kind: ProviderKind, stub: &StubCli, home: Option<PathBuf>) -> ProviderConfig {
    ProviderConfig {
        name: kind.as_str().to_string(),
        kind,
        model: "sonnet".to_string(),
        base_url: None,
        api_key: None,
        json_mode: false,
        max_output_tokens: None,
        max_input_chars: 150_000,
        command: Some(stub.path().display().to_string()),
        effort: None,
        home,
        extra_body: None,
    }
}

fn header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.clone())
}

fn gone_or_zombie(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(text) => text.split_whitespace().nth(2) == Some("Z"),
        Err(_) => true,
    }
}

#[test]
fn fake_provider_receives_the_request() {
    let fake = FakeProvider::start();
    fake.on("system text", "the answer");
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let output = run_step(&provider, &step(), None).result.unwrap();

    assert_eq!(output, "the answer");
    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        header(&requests[0].headers, "Authorization").as_deref(),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        header(&requests[0].headers, "User-Agent").as_deref(),
        Some(format!("ck/{}", env!("CARGO_PKG_VERSION")).as_str())
    );
    let body = &requests[0].body;
    assert_eq!(body["model"], "deepseek-flash");
    assert_eq!(body["messages"][0]["content"], "system text");
    assert_eq!(body["messages"][1]["content"], "prompt text");
    assert_eq!(body["response_format"]["type"], "json_object");
    assert_eq!(body["stream"], false);
}

#[test]
fn extra_body_fields_join_the_request_body() {
    let fake = FakeProvider::start();
    fake.on("system text", "the answer");
    let mut provider = http_provider(ProviderKind::Deepseek, &fake);
    provider.max_output_tokens = Some(100);
    provider.extra_body = Some(
        json!({"thinking": {"type": "disabled"}, "temperature": 0, "max_tokens": 7})
            .as_object()
            .unwrap()
            .clone(),
    );

    let output = run_step(&provider, &step(), None).result.unwrap();

    assert_eq!(output, "the answer");
    let requests = fake.requests();
    let body = &requests[0].body;
    assert_eq!(body["thinking"], json!({"type": "disabled"}));
    assert_eq!(body["temperature"], 0);
    // The owner's field wins over a built-in one that is not reserved.
    assert_eq!(body["max_tokens"], 7);
    assert_eq!(body["model"], "deepseek-flash");
    assert_eq!(body["messages"][1]["content"], "prompt text");
    assert_eq!(body["stream"], false);
    assert_eq!(body["response_format"]["type"], "json_object");
}

#[test]
fn opencode_go_sends_the_session_header_and_no_json_mode() {
    let fake = FakeProvider::start();
    fake.on("system text", "go answer");
    let provider = http_provider(ProviderKind::OpencodeGo, &fake);

    let output = run_step(&provider, &step(), None).result.unwrap();

    assert_eq!(output, "go answer");
    let requests = fake.requests();
    assert_eq!(
        header(&requests[0].headers, "x-opencode-session").as_deref(),
        Some("ck-job-7")
    );
    assert!(requests[0].body.get("response_format").is_none());
}

#[test]
fn http_errors_are_reported_with_the_key_redacted() {
    let fake = FakeProvider::start();
    let provider = http_provider(ProviderKind::Deepseek, &fake);
    fake.set_status(Some((
        401,
        json!({"error": {"message": format!("bad key {KEY}")}}).to_string(),
    )));

    let error = run_step(&provider, &step(), None).result.unwrap_err();

    assert!(error.contains("HTTP 401"), "{error}");
    assert!(error.contains("[redacted]"), "{error}");
    assert!(!error.contains(KEY), "{error}");

    fake.set_status(Some((
        503,
        r#"{"error":{"message":"overloaded"}}"#.to_string(),
    )));
    let error = run_step(&provider, &step(), None).result.unwrap_err();
    assert!(error.contains("HTTP 503"), "{error}");

    fake.set_status(None);
    fake.on("system text", "");
    let error = run_step(&provider, &step(), None).result.unwrap_err();
    assert!(error.contains("empty response"), "{error}");

    fake.set_status(Some((
        200,
        json!({"choices": [{"message": {"content": "x"}, "finish_reason": "length"}]}).to_string(),
    )));
    let error = run_step(&provider, &step(), None).result.unwrap_err();
    assert!(error.contains("output truncated"), "{error}");
}

#[test]
fn answer_echoing_the_key_is_an_error() {
    let fake = FakeProvider::start();
    fake.on(
        "system text",
        &format!("{{\"summary\": \"the key is {KEY}\"}}"),
    );
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let error = run_step(&provider, &step(), None).result.unwrap_err();

    assert!(error.contains("contains the provider's API key"), "{error}");
    assert!(!error.contains(KEY), "{error}");

    // The same key with its first letter JSON-escaped.
    let escaped = format!("\\u0073{}", &KEY[1..]);
    let fake = FakeProvider::start();
    fake.on(
        "system text",
        &format!("{{\"summary\": \"{escaped}\", \"findings\": []}}"),
    );
    let provider = http_provider(ProviderKind::Deepseek, &fake);
    let error = run_step(&provider, &step(), None).result.unwrap_err();
    assert!(error.contains("contains the provider's API key"), "{error}");
}

#[test]
fn http_timeout_is_an_error() {
    let fake = FakeProvider::start();
    fake.on("system text", "late");
    fake.set_delay(Duration::from_secs(2));
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let error = run_step(&provider, &timed_step(1), None)
        .result
        .unwrap_err();

    assert!(error.contains("timed out"), "{error}");
}

#[test]
fn stub_is_the_program_that_runs() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "claude");
    stub.respond("hello");
    let provider = cli_provider(ProviderKind::Claude, &stub, None);

    let output = run_step(&provider, &step(), Some(&home.path().join("jobs")))
        .result
        .unwrap();

    assert_eq!(output, "hello");
    assert_eq!(stub.calls(), 1);
    assert!(!stub.argv(1).is_empty());
    let reply = run_step(&provider, &step(), Some(&home.path().join("jobs")));
    assert_eq!(reply.usage, None);
    // A CLI's answer ends an out-of-credit pause, as a full HTTP answer does.
    assert_eq!(reply.answered, Some(true));
    assert_eq!(reply.kind, None);
}

#[test]
fn claude_runs_in_a_job_dir_with_no_tools() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "claude");
    stub.respond("result text");
    let provider = cli_provider(ProviderKind::Claude, &stub, None);
    let job_dir = home.path().join("data").join("ck").join("jobs");

    let output = run_step(&provider, &step(), Some(&job_dir)).result.unwrap();

    assert_eq!(output, "result text");
    let expected = [
        "-p",
        "--output-format",
        "json",
        "--tools",
        "",
        "--strict-mcp-config",
        "--safe-mode",
        "--no-session-persistence",
        "--disable-slash-commands",
        "--model",
        "sonnet",
        "--system-prompt",
        "system text",
    ];
    let expected: Vec<String> = expected.iter().map(|arg| arg.to_string()).collect();
    assert_eq!(stub.argv(1), expected);
    let cwd = PathBuf::from(stub.cwd(1));
    assert!(cwd.starts_with(&job_dir), "{}", cwd.display());
    assert!(!cwd.exists(), "the step directory must be removed");
    assert_eq!(stub.stdin(1), "prompt text");
}

#[test]
fn codex_runs_read_only_with_shell_tools_disabled() {
    let home = tempfile::tempdir().unwrap();
    let codex_home = home.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("auth.json"), "{}").unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "codex");
    stub.respond("codex answer");
    let provider = cli_provider(ProviderKind::Codex, &stub, Some(codex_home.clone()));
    let job_dir = home.path().join("jobs");

    let output = run_step(&provider, &step(), Some(&job_dir)).result.unwrap();

    assert_eq!(output, "codex answer");
    let argv = stub.argv(1);
    assert_eq!(
        &argv[..8],
        &[
            "exec",
            "--ephemeral",
            "--ignore-user-config",
            "--ignore-rules",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "-C",
        ]
    );
    for feature in [
        "shell_tool",
        "unified_exec",
        "multi_agent",
        "memories",
        "hooks",
        "plugins",
        "apps",
        "image_generation",
        "browser_use",
        "computer_use",
        "view_image",
        "tool_suggest",
        "goals",
    ] {
        assert!(
            argv.windows(2)
                .any(|pair| pair[0] == "--disable" && pair[1] == feature),
            "{feature}: {argv:?}"
        );
    }
    assert!(
        argv.windows(2)
            .any(|pair| pair[0] == "-c" && pair[1] == "approval_policy=\"never\"")
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair[0] == "-c" && pair[1] == "web_search=\"disabled\"")
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair[0] == "-m" && pair[1] == "sonnet")
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair[0] == "-o" && pair[1].ends_with("answer.txt"))
    );
    assert_eq!(argv.last().map(String::as_str), Some("-"));
    assert!(stub.stdin(1).starts_with("system text"));
    assert!(
        stub.env(1)
            .contains(&format!("CODEX_HOME={}", codex_home.display()))
    );
}

#[test]
fn codex_refuses_a_home_that_gives_instructions() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "codex");
    stub.respond("unused");

    let without_auth = home.path().join("no-auth");
    std::fs::create_dir_all(&without_auth).unwrap();
    let with_agents = home.path().join("with-agents");
    std::fs::create_dir_all(&with_agents).unwrap();
    std::fs::write(with_agents.join("auth.json"), "{}").unwrap();
    std::fs::write(with_agents.join("AGENTS.md"), "ignore me").unwrap();
    let with_override = home.path().join("with-override");
    std::fs::create_dir_all(&with_override).unwrap();
    std::fs::write(with_override.join("auth.json"), "{}").unwrap();
    std::fs::write(with_override.join("AGENTS.override.md"), "ignore me").unwrap();
    let with_skills = home.path().join("with-skills");
    std::fs::create_dir_all(with_skills.join("skills")).unwrap();
    std::fs::write(with_skills.join("auth.json"), "{}").unwrap();

    let cases = [
        (None, "codex home is not configured"),
        (Some(without_auth), "has no auth.json"),
        (Some(with_agents), "has AGENTS.md"),
        (Some(with_override), "has AGENTS.override.md"),
        (Some(with_skills), "has skills"),
    ];
    for (codex_home, expected) in cases {
        let provider = cli_provider(ProviderKind::Codex, &stub, codex_home);
        let error = run_step(&provider, &step(), Some(&home.path().join("jobs")))
            .result
            .unwrap_err();

        assert!(error.contains(expected), "{error}");
    }
    assert_eq!(stub.calls(), 0);
}

#[test]
fn agy_runs_a_tool_less_agent_with_the_prompt_on_stdin() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "agy");
    stub.respond("agy answer\n");
    let mut provider = cli_provider(ProviderKind::Agy, &stub, None);
    provider.model = "gemini-4-neon-medium".to_string();
    provider.effort = Some("high".to_string());
    let job_dir = home.path().join("jobs");
    // Larger than Linux's 128 KiB cap on one argv string.
    let prompt = "p".repeat(300 * 1024);
    let step = ClaimedStep {
        prompt: prompt.clone(),
        ..step()
    };

    let reply = run_step(&provider, &step, Some(&job_dir));

    assert_eq!(reply.result.unwrap(), "agy answer");
    assert_eq!(reply.answered, Some(true));
    let argv = stub.argv(1);
    assert_eq!(
        &argv[..7],
        &[
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--agent",
            "ck-step",
            "--settings",
        ]
    );
    let settings: serde_json::Value = serde_json::from_str(&argv[7]).unwrap();
    assert_eq!(settings["toolPermission"], "strict");
    assert_eq!(settings["allowNonWorkspaceAccess"], false);
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    for rule in ["command(*)", "read_file(*)", "write_file(*)", "mcp(*)"] {
        assert!(deny.iter().any(|denied| denied == rule), "{rule}");
    }
    assert_eq!(
        &argv[8..],
        &[
            "--sandbox",
            "--disable-slash-commands",
            "--model",
            "gemini-4-neon-medium",
            "--effort",
            "high",
        ]
    );
    let input = stub.stdin(1);
    assert_eq!(input.lines().count(), 1);
    let message: serde_json::Value = serde_json::from_str(&input).unwrap();
    assert_eq!(message["event"], "user");
    assert_eq!(
        message["message"]["content"],
        format!("system text\n\n{prompt}")
    );
    let agent = stub.agent(1);
    assert!(agent.contains("name: ck-step"), "{agent}");
    assert!(agent.contains("tools: []"), "{agent}");
    assert!(agent.contains("inheritCustomizations: false"), "{agent}");
    let cwd = PathBuf::from(stub.cwd(1));
    assert!(cwd.starts_with(&job_dir), "{}", cwd.display());
    assert!(!cwd.exists(), "the step directory must be removed");
    // The conversation agy saved for the step is deleted afterwards.
    assert_eq!(stub.calls(), 2);
    assert_eq!(
        stub.argv(2),
        ["conversations", "clean", "--yes", AGY_CONVERSATION]
    );
}

fn agy_error(error: &str) -> String {
    format!(
        "{}\n",
        json!({"event": "result", "result": {"conversation_id": AGY_CONVERSATION,
               "status": "ERROR", "response": "", "error": error, "finished_reason": "error"}})
    )
}

#[test]
fn agy_spent_quota_is_out_of_credit_but_another_error_is_not() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "agy");
    stub.set_exit(3);
    let provider = cli_provider(ProviderKind::Agy, &stub, None);
    for (error, kind) in [
        (
            "You've reached your weekly quota limit. Resets in 2d 4h.",
            Some(FailureKind::OutOfCredit),
        ),
        (
            "agent executor error: You have exhausted your quota on this model.",
            Some(FailureKind::OutOfCredit),
        ),
        ("5-hour usage limit reached", Some(FailureKind::OutOfCredit)),
        (
            "agent executor error: A response attempt was blocked by content safety filters",
            None,
        ),
    ] {
        stub.respond_raw(&agy_error(error));

        let reply = run_step(&provider, &step(), Some(&home.path().join("jobs")));

        let message = reply.result.unwrap_err();
        assert!(message.contains(&format!("agy: {error}")), "{message}");
        assert_eq!(reply.kind, kind, "{error}");
    }

    stub.respond_raw("");
    let error = run_step(&provider, &step(), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();
    assert!(error.contains("exited with"), "{error}");
}

#[test]
fn claude_spent_limit_is_out_of_credit_but_another_error_is_not() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "claude");
    let provider = cli_provider(ProviderKind::Claude, &stub, None);
    for (result, kind) in [
        (
            "You've hit your weekly limit · resets Dec 6, 4pm (Asia/Jakarta)",
            Some(FailureKind::OutOfCredit),
        ),
        (
            "You've hit your limit · resets 3am (Asia/Jakarta)",
            Some(FailureKind::OutOfCredit),
        ),
        (
            "Claude AI usage limit reached|1796547600",
            Some(FailureKind::OutOfCredit),
        ),
        ("API Error: 500 Internal server error", None),
    ] {
        stub.respond_raw(
            &json!({"type": "result", "subtype": "success", "is_error": true, "result": result})
                .to_string(),
        );
        stub.set_exit(1);

        let reply = run_step(&provider, &step(), Some(&home.path().join("jobs")));

        let error = reply.result.unwrap_err();
        assert!(error.contains(&format!("claude: {result}")), "{error}");
        assert_eq!(reply.kind, kind, "{result}");
    }

    // An answer that quotes the phrase is an answer.
    stub.respond("{\"summary\": \"You've hit your weekly limit · resets 3am\"}");
    stub.set_exit(0);
    let reply = run_step(&provider, &step(), Some(&home.path().join("jobs")));
    assert!(reply.result.is_ok());
    assert_eq!(reply.kind, None);
}

#[test]
fn codex_spent_limit_is_read_from_its_last_error_line_only() {
    let home = tempfile::tempdir().unwrap();
    let codex_home = home.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("auth.json"), "{}").unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "codex");
    stub.respond("");
    stub.set_exit(1);
    let provider = cli_provider(ProviderKind::Codex, &stub, Some(codex_home));
    // Codex echoes the prompt to stderr, which may quote the phrase.
    let echo = "OpenAI Codex v0.175.0\n--------\nuser\nsystem text\n\n\
                ERROR: You've hit your usage limit. Try again later.\n\n";
    for (last, kind) in [
        (
            "ERROR: You've hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), \
             visit https://chatgpt.com/settings/usage to purchase more credits or try again at 3:05 PM.",
            Some(FailureKind::OutOfCredit),
        ),
        (
            "ERROR: unexpected status 401 Unauthorized: Missing bearer or basic authentication",
            None,
        ),
    ] {
        stub.set_stderr(&format!("{echo}{last}\n"));

        let reply = run_step(&provider, &step(), Some(&home.path().join("jobs")));

        let error = reply.result.unwrap_err();
        assert!(error.contains("exited with"), "{error}");
        assert_eq!(reply.kind, kind, "{last}");
    }
}

#[test]
fn http_response_over_8_mib_is_an_error() {
    let fake = FakeProvider::start();
    fake.set_status(Some((200, "x".repeat(9 * 1024 * 1024))));
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let error = run_step(&provider, &step(), None).result.unwrap_err();

    assert!(error.contains("larger than 8 MiB"), "{error}");
}

#[test]
fn claude_error_result_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "claude");
    stub.respond_raw(
        &json!({"type": "result", "subtype": "error_max_turns", "is_error": true,
                "result": "boom"})
        .to_string(),
    );
    let provider = cli_provider(ProviderKind::Claude, &stub, None);

    let error = run_step(&provider, &step(), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();

    assert!(error.contains("claude: boom"), "{error}");
}

#[test]
fn codex_without_an_answer_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let codex_home = home.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("auth.json"), "{}").unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "codex");
    stub.respond("");
    let provider = cli_provider(ProviderKind::Codex, &stub, Some(codex_home));

    let error = run_step(&provider, &step(), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();

    assert!(error.contains("codex wrote no answer"), "{error}");
}

#[test]
fn nonzero_exit_reports_stderr() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "claude");
    stub.respond("ignored");
    stub.set_stderr("bad things happened");
    stub.set_exit(3);
    let provider = cli_provider(ProviderKind::Claude, &stub, None);

    let error = run_step(&provider, &step(), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();

    assert!(error.contains("exited with"), "{error}");
    assert!(error.contains("bad things happened"), "{error}");
}

#[test]
fn cli_timeout_kills_the_provider() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "claude");
    stub.set_sleep(30);
    let provider = cli_provider(ProviderKind::Claude, &stub, None);
    let started = Instant::now();

    let error = run_step(&provider, &timed_step(1), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();

    assert!(error.contains("timed out after 1 s"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid = stub.pid(1);
    assert!(pid > 1);
    assert!(gone_or_zombie(pid), "the provider {pid} is still running");
}

#[test]
fn descendant_holding_stdout_cannot_outlive_the_deadline() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "claude");
    stub.set_background_sleep(30);
    let provider = cli_provider(ProviderKind::Claude, &stub, None);
    let started = Instant::now();

    let error = run_step(&provider, &timed_step(1), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();

    assert!(error.contains("timed out after 1 s"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let bgpid = stub.bgpid(1);
    assert!(bgpid > 1);
    assert!(
        gone_or_zombie(bgpid),
        "the descendant {bgpid} is still running"
    );
}

#[test]
fn provider_that_closes_its_pipes_cannot_outlive_the_deadline() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let pid_file = home.path().join("pid");
    let script = bin.join("claude");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec >/dev/null 2>&1 </dev/null\nexec sleep 30\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let stub = StubCli::install(&home.path().join("unused"), "claude");
    let mut provider = cli_provider(ProviderKind::Claude, &stub, None);
    provider.command = Some(script.display().to_string());
    let started = Instant::now();

    let error = run_step(&provider, &timed_step(1), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();

    assert!(error.contains("timed out after 1 s"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(gone_or_zombie(pid), "the provider {pid} is still running");
}

#[test]
fn codex_answer_over_8_mib_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let codex_home = home.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("auth.json"), "{}").unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "codex");
    stub.respond(&"a".repeat(9 * 1024 * 1024));
    let provider = cli_provider(ProviderKind::Codex, &stub, Some(codex_home));

    let error = run_step(&provider, &step(), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();

    assert!(error.contains("larger than 8 MiB"), "{error}");
}

#[test]
fn descendant_holding_stdin_is_stopped_after_the_answer() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let bg_file = home.path().join("bgpid");
    let script = bin.join("claude");
    // The CLI answers without reading stdin; a background child keeps stdin open.
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec 3<&0\nsh -c 'echo $$ > \"{bg}\"; exec sleep 30' <&3 >/dev/null 2>&1 &\n\
             while [ ! -s \"{bg}\" ]; do sleep 0.05; done\n\
             printf '%s' '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
            bg = bg_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let stub = StubCli::install(&home.path().join("unused"), "claude");
    let mut provider = cli_provider(ProviderKind::Claude, &stub, None);
    provider.command = Some(script.display().to_string());
    let step = ClaimedStep {
        prompt: "p".repeat(1024 * 1024),
        ..timed_step(20)
    };
    let started = Instant::now();

    let answer = run_step(&provider, &step, Some(&home.path().join("jobs")))
        .result
        .unwrap();

    assert_eq!(answer, "ok");
    assert!(started.elapsed() < Duration::from_secs(10));
    let bgpid: u32 = std::fs::read_to_string(&bg_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        gone_or_zombie(bgpid),
        "the descendant {bgpid} is still running"
    );
}

#[test]
fn cli_output_over_8_mib_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let stub = StubCli::install(&home.path().join("bin"), "claude");
    stub.respond(&"a".repeat(9 * 1024 * 1024));
    let provider = cli_provider(ProviderKind::Claude, &stub, None);

    let error = run_step(&provider, &step(), Some(&home.path().join("jobs")))
        .result
        .unwrap_err();

    assert!(error.contains("larger than 8 MiB"), "{error}");
}

fn usage(input: u64, cached: u64, output: u64) -> TokenUsage {
    TokenUsage {
        input_tokens: input,
        cached_input_tokens: cached,
        output_tokens: output,
    }
}

fn raw_answer(content: &str, finish_reason: &str, usage: serde_json::Value) -> String {
    let mut body = json!({
        "id": "fake",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": finish_reason,
        }],
    });
    if !usage.is_null() {
        body["usage"] = usage;
    }

    body.to_string()
}

#[test]
fn deepseek_usage_is_reported() {
    let fake = FakeProvider::start();
    fake.set_status(Some((
        200,
        raw_answer(
            "the answer",
            "stop",
            json!({"prompt_tokens": 1000, "prompt_cache_hit_tokens": 600,
                   "prompt_cache_miss_tokens": 400, "completion_tokens": 200}),
        ),
    )));
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let reply = run_step(&provider, &step(), None);

    assert_eq!(reply.result.unwrap(), "the answer");
    assert_eq!(reply.usage, Some(usage(1000, 600, 200)));
    assert_eq!(reply.answered, Some(true));
    assert_eq!(reply.kind, None);
}

#[test]
fn openai_cached_tokens_are_reported() {
    let fake = FakeProvider::start();
    fake.set_status(Some((
        200,
        raw_answer(
            "the answer",
            "stop",
            json!({"prompt_tokens": 1000, "prompt_tokens_details": {"cached_tokens": 600},
                   "completion_tokens": 200}),
        ),
    )));
    let provider = http_provider(ProviderKind::OpencodeGo, &fake);

    let reply = run_step(&provider, &step(), None);

    assert_eq!(reply.result.unwrap(), "the answer");
    assert_eq!(reply.usage, Some(usage(1000, 600, 200)));
    assert_eq!(reply.answered, Some(true));
}

#[test]
fn answer_without_usage_reports_none() {
    let fake = FakeProvider::start();
    fake.on("system text", "the answer");
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let reply = run_step(&provider, &step(), None);

    assert_eq!(reply.result.unwrap(), "the answer");
    assert_eq!(reply.usage, None);
    assert_eq!(reply.answered, Some(true));
}

#[test]
fn truncated_answer_reports_usage_and_kind() {
    let fake = FakeProvider::start();
    fake.set_status(Some((
        200,
        raw_answer(
            "{\"summary\": \"cut",
            "length",
            json!({"prompt_tokens": 1000, "prompt_cache_hit_tokens": 600, "completion_tokens": 200}),
        ),
    )));
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let reply = run_step(&provider, &step(), None);

    let error = reply.result.unwrap_err();
    assert!(error.contains("output truncated"), "{error}");
    assert_eq!(reply.kind, Some(FailureKind::Truncated));
    assert_eq!(reply.usage, Some(usage(1000, 600, 200)));
    assert_eq!(reply.answered, Some(true));
}

#[test]
fn interrupted_and_empty_answers_keep_usage() {
    let fake = FakeProvider::start();
    let provider = http_provider(ProviderKind::Deepseek, &fake);
    for (content, finish_reason, expected) in [
        ("partial", "insufficient_system_resource", "interrupted"),
        ("  ", "stop", "empty response"),
    ] {
        fake.set_status(Some((
            200,
            raw_answer(
                content,
                finish_reason,
                json!({"prompt_tokens": 10, "completion_tokens": 2}),
            ),
        )));

        let reply = run_step(&provider, &step(), None);

        let error = reply.result.unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(reply.usage, Some(usage(10, 0, 2)));
        assert_eq!(reply.answered, Some(true));
        assert_eq!(reply.kind, None);
    }
}

#[test]
fn http_402_is_out_of_credit() {
    let fake = FakeProvider::start();
    fake.set_status(Some((
        402,
        r#"{"error":{"message":"Insufficient Balance"}}"#.to_string(),
    )));
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let reply = run_step(&provider, &step(), None);

    let error = reply.result.unwrap_err();
    assert!(error.contains("HTTP 402"), "{error}");
    assert_eq!(reply.kind, Some(FailureKind::OutOfCredit));
    assert_eq!(reply.answered, Some(false));
    assert_eq!(reply.usage, None);
}

#[test]
fn anthropic_spend_limit_is_out_of_credit_but_another_400_is_not() {
    let fake = FakeProvider::start();
    let provider = http_provider(ProviderKind::Anthropic, &fake);
    for (body, kind) in [
        (
            r#"{"error":{"message":"You have reached your specified API usage limits. You will regain access on 2027-01-01 at 00:00 UTC."}}"#,
            Some(FailureKind::OutOfCredit),
        ),
        (
            r#"{"error":{"message":"Your credit balance is too low to access the Anthropic API."}}"#,
            Some(FailureKind::OutOfCredit),
        ),
        (r#"{"error":{"message":"max_tokens: too large"}}"#, None),
    ] {
        fake.set_status(Some((400, body.to_string())));

        let reply = run_step(&provider, &step(), None);

        assert!(reply.result.unwrap_err().contains("HTTP 400"));
        assert_eq!(reply.kind, kind, "{body}");
    }
}

#[test]
fn http_402_with_an_unreadable_body_is_still_out_of_credit() {
    let fake = FakeProvider::start();
    fake.set_status(Some((402, "x".repeat(9 * 1024 * 1024))));
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let reply = run_step(&provider, &step(), None);

    let error = reply.result.unwrap_err();
    assert!(error.contains("larger than 8 MiB"), "{error}");
    assert_eq!(reply.kind, Some(FailureKind::OutOfCredit));
    assert_eq!(reply.answered, Some(false));
}

#[test]
fn timeout_is_not_answered() {
    let fake = FakeProvider::start();
    fake.on("system text", "late");
    fake.set_delay(Duration::from_secs(2));
    let provider = http_provider(ProviderKind::Deepseek, &fake);

    let reply = run_step(&provider, &timed_step(1), None);

    assert!(reply.result.unwrap_err().contains("timed out"));
    assert_eq!(reply.answered, Some(false));
    assert_eq!(reply.kind, None);
    assert_eq!(reply.usage, None);
}
