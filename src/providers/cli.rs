use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::api::ClaimedStep;
use crate::config::{ProviderConfig, ProviderKind};
use crate::ids;

const CLI_OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(50);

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

fn claude_output(stdout: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(stdout);
    let value: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|error| format!("claude: invalid JSON output: {error}"))?;
    if value["type"] == "result" && value["is_error"] == false && value["subtype"] == "success" {
        return value["result"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "claude: no result text".to_string());
    }
    let reason = value["result"]
        .as_str()
        .or_else(|| value["subtype"].as_str())
        .unwrap_or("unexpected output");

    Err(format!("claude: {reason}"))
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

fn run_in_dir(provider: &ProviderConfig, step: &ClaimedStep, dir: &Path) -> Result<String, String> {
    let (program, args, input) = step_arguments(provider, step, dir);
    let child = spawn(provider, &program, &args, dir)?;
    let finished = supervise(child, &input, step.timeout_secs)?;

    if finished.overflow {
        return Err("output larger than 8 MiB".to_string());
    }
    if !finished.status.success() {
        let stderr = &finished.stderr;
        let start = stderr.len().saturating_sub(500);
        let tail = String::from_utf8_lossy(&stderr[start..]);

        return Err(format!("exited with {}: {}", finished.status, tail.trim()));
    }

    match provider.kind {
        ProviderKind::Claude => claude_output(&finished.stdout),
        _ => codex_output(dir),
    }
}

pub fn run(
    provider: &ProviderConfig,
    step: &ClaimedStep,
    job_dir: Option<&Path>,
) -> Result<String, String> {
    let Some(job_dir) = job_dir else {
        return Err("CLI providers need a job directory".to_string());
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
