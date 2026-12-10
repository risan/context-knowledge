use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::api::{ClaimedStep, FailureKind};
use crate::config::{ProviderConfig, ProviderKind};
use crate::ids;
use crate::providers::ProviderReply;

const CLI_OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(50);

/// The agent every agy step runs as, written into the step directory: no
/// tools, and none of the user's rules (`AGENTS.md`), skills, MCP servers,
/// plugins or subagents.
const AGY_AGENT: &str = "ck-step";
const AGY_AGENT_FILE: &str = "---
name: ck-step
description: Answers one ck job step, with no tools.
mainAgent: true
subagent: false
hidden: true
excludeDefaultComponents: true
inheritCustomizations: false
inheritMcp: false
tools: []
skills: []
rules: []
agents: []
plugins: []
---
# ck-step
Answer the user's message.
";

/// Session-only agy settings over the user's `settings.json`: every tool kind
/// denied, strict approval (a headless run refuses what would need one), and
/// no access outside the step directory.
const AGY_SETTINGS: &str = r#"{"toolPermission":"strict","agentMode":"","allowNonWorkspaceAccess":false,"trustedWorkspaces":[],"permissions":{"allow":[],"deny":["command(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)","mcp(*)"]}}"#;

const AGY_CLEAN_TIMEOUT_SECS: u64 = 60;

fn codex_features() -> [&'static str; 14] {
    [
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
        "web_search",
    ]
}

pub fn check_codex_home(provider: &ProviderConfig) -> Result<(), String> {
    let Some(home) = &provider.home else {
        return Err(
            "codex home is not configured; ck runs codex only with a home that gives it no instructions"
                .to_string(),
        );
    };
    let display = home.display();
    if !home.is_dir() {
        return Err(format!(
            "codex home {display} is not a directory; ck runs codex only with a home that gives it no instructions"
        ));
    }
    if !home.join("auth.json").is_file() {
        return Err(format!(
            "codex home {display} has no auth.json (run: CODEX_HOME={display} codex login); ck runs codex only with a home that gives it no instructions"
        ));
    }
    for name in ["AGENTS.md", "AGENTS.override.md"] {
        if home.join(name).exists() {
            return Err(format!(
                "codex home {display} has {name}; ck runs codex only with a home that gives it no instructions"
            ));
        }
    }
    if home.join("skills").exists() {
        return Err(format!(
            "codex home {display} has skills; ck runs codex only with a home that gives it no instructions"
        ));
    }

    Ok(())
}

fn step_arguments(
    provider: &ProviderConfig,
    step: &ClaimedStep,
    dir: &Path,
) -> (String, Vec<String>, String) {
    match provider.kind {
        ProviderKind::Claude => {
            let program = provider
                .command
                .clone()
                .unwrap_or_else(|| "claude".to_string());
            let mut args = vec![
                "-p".to_string(),
                "--output-format".to_string(),
                "json".to_string(),
                "--tools".to_string(),
                String::new(),
                "--strict-mcp-config".to_string(),
                "--safe-mode".to_string(),
                "--no-session-persistence".to_string(),
                "--disable-slash-commands".to_string(),
                "--model".to_string(),
                provider.model.clone(),
            ];
            if let Some(effort) = &provider.effort {
                args.push("--effort".to_string());
                args.push(effort.clone());
            }
            args.push("--system-prompt".to_string());
            args.push(step.system.clone());

            (program, args, step.prompt.clone())
        }
        ProviderKind::Agy => {
            let program = provider
                .command
                .clone()
                .unwrap_or_else(|| "agy".to_string());
            let mut args = vec![
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--input-format".to_string(),
                "stream-json".to_string(),
                "--agent".to_string(),
                AGY_AGENT.to_string(),
                "--settings".to_string(),
                AGY_SETTINGS.to_string(),
                "--sandbox".to_string(),
                "--disable-slash-commands".to_string(),
                "--model".to_string(),
                provider.model.clone(),
            ];
            if let Some(effort) = &provider.effort {
                args.push("--effort".to_string());
                args.push(effort.clone());
            }
            // One stream-json message on stdin: Linux caps a single argv
            // string at 128 KiB, below a large prompt. agy has no system
            // prompt option.
            let message = json!({
                "event": "user",
                "message": {
                    "role": "user",
                    "content": format!("{}\n\n{}", step.system, step.prompt),
                },
            });
            let mut input = message.to_string();
            input.push('\n');

            (program, args, input)
        }
        _ => {
            let program = provider
                .command
                .clone()
                .unwrap_or_else(|| "codex".to_string());
            let mut args = vec![
                "exec".to_string(),
                "--ephemeral".to_string(),
                "--ignore-user-config".to_string(),
                "--ignore-rules".to_string(),
                "--skip-git-repo-check".to_string(),
                "--sandbox".to_string(),
                "read-only".to_string(),
                "-C".to_string(),
                dir.display().to_string(),
            ];
            for feature in codex_features()
                .into_iter()
                .filter(|feature| *feature != "web_search")
            {
                args.push("--disable".to_string());
                args.push(feature.to_string());
            }
            args.push("-c".to_string());
            args.push("approval_policy=\"never\"".to_string());
            args.push("-c".to_string());
            args.push("web_search=\"disabled\"".to_string());
            args.push("-m".to_string());
            args.push(provider.model.clone());
            if let Some(effort) = &provider.effort {
                args.push("-c".to_string());
                args.push(format!("model_reasoning_effort={effort}"));
            }
            args.push("-o".to_string());
            args.push(dir.join("answer.txt").display().to_string());
            args.push("-".to_string());

            (program, args, format!("{}\n\n{}", step.system, step.prompt))
        }
    }
}

/// Removes every ck setting from a child's environment: CK_TOKEN, CK_SERVER,
/// CK_CONFIG and any other CK_ variable.
pub(crate) fn isolate(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"CK_") {
            command.env_remove(key);
        }
    }
}

fn spawn(
    provider: &ProviderConfig,
    program: &str,
    args: &[String],
    dir: &Path,
) -> Result<Child, String> {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir);
    isolate(&mut command);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(home) = &provider.home {
        command.env("CODEX_HOME", home);
    }
    command.process_group(0);
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(std::io::Error::last_os_error());
            }

            Ok(())
        });
    }

    command
        .spawn()
        .map_err(|error| format!("cannot run {program}: {error}"))
}

pub(crate) fn kill_group(pid: u32) {
    let Ok(group) = libc::pid_t::try_from(pid) else {
        return;
    };
    if group <= 1 {
        return;
    }

    unsafe {
        libc::killpg(group, libc::SIGKILL);
    }
}

pub(crate) struct Finished {
    pub(crate) status: std::process::ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) overflow: bool,
}

pub(crate) fn supervise(
    mut child: Child,
    input: &str,
    timeout_secs: u64,
) -> Result<Finished, String> {
    let pid = child.id();
    let stdin = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "no stdout pipe".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "no stderr pipe".to_string())?;
    let (sender, receiver) = mpsc::channel();

    let input = input.to_string();
    let (written_sender, written) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(input.as_bytes());
        }
        let _ = written_sender.send(());
    });
    let pipes: Vec<(bool, Box<dyn Read + Send>)> =
        vec![(true, Box::new(stdout)), (false, Box::new(stderr))];
    for (is_stdout, mut pipe) in pipes {
        let sender = sender.clone();
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let mut reader = (&mut pipe).take(CLI_OUTPUT_LIMIT + 1);
            let _ = reader.read_to_end(&mut buffer);
            let overflow = buffer.len() as u64 > CLI_OUTPUT_LIMIT;
            let _ = sender.send((is_stdout, buffer, overflow));
        });
    }
    drop(sender);

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut status = None;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut overflow = false;
    let mut readers = 0;
    loop {
        if status.is_none() {
            status = child
                .try_wait()
                .map_err(|error| format!("cannot poll {pid}: {error}"))?;
        }
        if status.is_some() && readers == 2 {
            // The CLI exited with its prompt not fully read: a descendant still
            // holds stdin. End the group so the writer and that descendant go.
            if written.try_recv().is_err() {
                kill_group(pid);
                let _ = written.recv_timeout(Duration::from_secs(2));
            }
            break;
        }
        if Instant::now() >= deadline {
            kill_group(pid);
            if status.is_none() {
                let _ = child.wait();
            }
            let reader_deadline = Instant::now() + Duration::from_secs(2);
            while readers < 2 {
                let remaining = reader_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match receiver.recv_timeout(remaining) {
                    Ok(_) => readers += 1,
                    Err(_) => break,
                }
            }

            return Err(format!("timed out after {timeout_secs} s"));
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(remaining.min(POLL)) {
            Ok((is_stdout, buffer, flag)) => {
                overflow |= flag;
                if is_stdout {
                    out = buffer;
                } else {
                    err = buffer;
                }
                readers += 1;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Both readers are done, but the child may still run with its
            // pipes closed: keep polling it until the deadline.
            Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(remaining.min(POLL)),
        }
    }

    let status = match status {
        Some(status) => status,
        None => child
            .wait()
            .map_err(|error| format!("cannot reap {pid}: {error}"))?,
    };

    Ok(Finished {
        status,
        stdout: out,
        stderr: err,
        overflow,
    })
}

/// A failed CLI run; `kind` is `OutOfCredit` when the CLI said a usage limit,
/// quota or credit ran out.
struct Failure {
    error: String,
    kind: Option<FailureKind>,
}

impl From<String> for Failure {
    fn from(error: String) -> Failure {
        Failure { error, kind: None }
    }
}

impl Failure {
    fn spent(error: String, out_of_credit: bool) -> Failure {
        Failure {
            error,
            kind: out_of_credit.then_some(FailureKind::OutOfCredit),
        }
    }
}

fn exit_error(finished: &Finished) -> String {
    let stderr = &finished.stderr;
    let start = stderr.len().saturating_sub(500);
    let tail = String::from_utf8_lossy(&stderr[start..]);

    format!("exited with {}: {}", finished.status, tail.trim())
}

/// The clause after the first `lead` in `text`, up to `·`, a line end or the
/// end of its sentence.
fn clause_after<'a>(text: &'a str, lead: &str) -> Option<&'a str> {
    let rest = &text[text.find(lead)? + lead.len()..];
    let clause = rest.split(['·', '\n']).next().unwrap_or_default();
    let clause = clause.split(". ").next().unwrap_or_default();

    Some(clause.trim_end().trim_end_matches('.'))
}

/// Claude Code's error result for a spent plan limit or usage credit, such as
/// `You've hit your weekly limit · resets Dec 6, 4pm (Asia/Jakarta)`.
fn claude_limit(text: &str) -> bool {
    clause_after(text, "You've hit your ").is_some_and(|clause| clause.ends_with("limit"))
        || [
            "Claude AI usage limit reached",
            "You're out of usage credits",
            "You're out of extra usage",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
}

/// Codex's final `ERROR:` line for a spent usage limit, credit or spend cap.
fn codex_limit(text: &str) -> bool {
    [
        "You've hit your usage limit",
        "You've reached your usage limit",
        "You've reached your workspace credit limit",
        "You're out of credits",
        "is out of credits",
        "You hit your spend cap",
        "Quota exceeded. Check your plan and billing details",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

/// agy's error for a spent model quota, such as `You've reached your weekly
/// quota limit. Resets ...` or `5-hour usage limit reached`.
fn agy_limit(text: &str) -> bool {
    clause_after(text, "You've reached your ").is_some_and(|clause| clause.ends_with("quota limit"))
        || [
            "You have exhausted your quota",
            "5-hour usage limit reached",
            "5-hour third-party usage limit reached",
            "prepaid balance is insufficient",
            "NON_RETRYABLE_QUOTA_EXCEEDED",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
}

fn claude_output(finished: &Finished) -> Result<String, Failure> {
    let text = String::from_utf8_lossy(&finished.stdout);
    let value: Value = match serde_json::from_str(text.trim()) {
        Ok(value) => value,
        Err(_) if !finished.status.success() => return Err(exit_error(finished).into()),
        Err(error) => return Err(format!("claude: invalid JSON output: {error}").into()),
    };
    let answered =
        value["type"] == "result" && value["is_error"] == false && value["subtype"] == "success";
    if answered && finished.status.success() {
        return value["result"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "claude: no result text".to_string().into());
    }
    // A non-zero exit fails the step even with an answer; only an error result
    // says more than the exit status and stderr.
    if answered || (value["type"] != "result" && !finished.status.success()) {
        return Err(exit_error(finished).into());
    }
    let reason = value["result"]
        .as_str()
        .or_else(|| value["subtype"].as_str())
        .unwrap_or("unexpected output");

    Err(Failure::spent(
        format!("claude: {reason}"),
        value["is_error"] == true && claude_limit(reason),
    ))
}

/// Codex prints the prompt to stderr before it runs, so only the last line,
/// its final `ERROR:`, can tell a spent usage limit.
fn codex_failure(finished: &Finished) -> Failure {
    let last = finished
        .stderr
        .trim_ascii_end()
        .rsplit(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    let last = String::from_utf8_lossy(last);

    Failure::spent(
        exit_error(finished),
        last.strip_prefix("ERROR: ").is_some_and(codex_limit),
    )
}

fn codex_output(dir: &Path) -> Result<String, String> {
    let file = std::fs::File::open(dir.join("answer.txt"))
        .map_err(|_| "codex wrote no answer".to_string())?;
    let mut bytes = Vec::new();
    file.take(CLI_OUTPUT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "codex wrote no answer".to_string())?;
    if bytes.len() as u64 > CLI_OUTPUT_LIMIT {
        return Err("output larger than 8 MiB".to_string());
    }
    let answer = String::from_utf8(bytes).map_err(|_| "codex answer is not UTF-8".to_string())?;
    let answer = answer.trim().to_string();
    if answer.is_empty() {
        return Err("codex wrote no answer".to_string());
    }

    Ok(answer)
}

fn write_agy_agent(dir: &Path) -> Result<(), String> {
    let agents = dir.join(".agents").join("agents");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&agents)
        .and_then(|()| std::fs::write(agents.join(format!("{AGY_AGENT}.md")), AGY_AGENT_FILE))
        .map_err(|error| format!("cannot write the agy agent: {error}"))
}

fn is_conversation_id(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

/// The answer of an agy run, from the `result` event that ends its stream,
/// and the conversation agy saved for it.
fn agy_output(finished: &Finished) -> (Option<String>, Result<String, Failure>) {
    let text = String::from_utf8_lossy(&finished.stdout);
    let result = text.lines().rev().find_map(|line| {
        let mut event: Value = serde_json::from_str(line).ok()?;
        if event["event"] != "result" {
            return None;
        }

        event.get_mut("result").map(Value::take)
    });
    let Some(result) = result else {
        let error = if finished.status.success() {
            "agy: no result in the output".to_string()
        } else {
            exit_error(finished)
        };

        return (None, Err(error.into()));
    };
    let conversation = result["conversation_id"]
        .as_str()
        .filter(|id| is_conversation_id(id))
        .map(str::to_string);
    // `finished_reason` is set only when the turn ended early.
    if result["status"] != "SUCCESS" || result.get("finished_reason").is_some() {
        let reason = result["error"]
            .as_str()
            .filter(|error| !error.is_empty())
            .or_else(|| result["finished_reason"].as_str())
            .or_else(|| result["status"].as_str())
            .unwrap_or("unexpected output");
        let failure = Failure::spent(format!("agy: {reason}"), agy_limit(reason));

        return (conversation, Err(failure));
    }
    let answer = match result["response"].as_str().map(str::trim) {
        _ if !finished.status.success() => Err(exit_error(finished).into()),
        Some(response) if !response.is_empty() => Ok(response.to_string()),
        _ => Err("agy: empty response".to_string().into()),
    };

    (conversation, answer)
}

/// Deletes the conversation agy saved for the step; claude and codex save no
/// session at all.
fn forget_agy_conversation(
    provider: &ProviderConfig,
    program: &str,
    conversation: &str,
    dir: &Path,
) {
    let args = ["conversations", "clean", "--yes", conversation].map(str::to_string);
    let Ok(child) = spawn(provider, program, &args, dir) else {
        return;
    };
    let cleaned = supervise(child, "", AGY_CLEAN_TIMEOUT_SECS)
        .is_ok_and(|finished| finished.status.success());
    // `clean` drops the conversation from agy's index but leaves its
    // transcripts, a copy of the prompt, in `brain/<id>` (agy 1.5.28).
    if cleaned && let Some(home) = std::env::var_os("HOME") {
        let _ = std::fs::remove_dir_all(
            Path::new(&home)
                .join(".gemini/antigravity-cli/brain")
                .join(conversation),
        );
    }
}

fn run_in_dir(
    provider: &ProviderConfig,
    step: &ClaimedStep,
    dir: &Path,
) -> Result<String, Failure> {
    if provider.kind == ProviderKind::Agy {
        write_agy_agent(dir)?;
    }
    let (program, args, input) = step_arguments(provider, step, dir);
    let child = spawn(provider, &program, &args, dir)?;
    let finished = supervise(child, &input, step.timeout_secs)?;

    if finished.overflow {
        return Err("output larger than 8 MiB".to_string().into());
    }

    match provider.kind {
        ProviderKind::Claude => claude_output(&finished),
        ProviderKind::Agy => {
            let (conversation, answer) = agy_output(&finished);
            if let Some(conversation) = conversation {
                forget_agy_conversation(provider, &program, &conversation, dir);
            }

            answer
        }
        _ if !finished.status.success() => Err(codex_failure(&finished)),
        _ => codex_output(dir).map_err(Failure::from),
    }
}

fn run_in_job_dir(
    provider: &ProviderConfig,
    step: &ClaimedStep,
    job_dir: Option<&Path>,
) -> Result<String, Failure> {
    let Some(job_dir) = job_dir else {
        return Err("CLI providers need a job directory".to_string().into());
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(job_dir)
        .map_err(|error| format!("cannot create the job directory: {error}"))?;
    let lease = ids::new_lease();
    let name = format!("job-{}-{}-{}", step.job, step.step, &lease[..6]);
    let dir: PathBuf = job_dir.join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|error| format!("cannot create the step directory: {error}"))?;

    let result = run_in_dir(provider, step, &dir);
    let _ = std::fs::remove_dir_all(&dir);

    result
}

pub fn run(provider: &ProviderConfig, step: &ClaimedStep, job_dir: Option<&Path>) -> ProviderReply {
    match run_in_job_dir(provider, step, job_dir) {
        // The CLI's answer is complete, as a fully read HTTP 2xx: it ends a
        // provider's out-of-credit pause.
        Ok(answer) => ProviderReply {
            result: Ok(answer),
            usage: None,
            answered: Some(true),
            kind: None,
        },
        Err(failure) => ProviderReply {
            result: Err(failure.error),
            usage: None,
            answered: None,
            kind: failure.kind,
        },
    }
}
