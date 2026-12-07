#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ck::model::{Action, Change, RecordContent, RecordState};
use serde_json::Value;

pub const TEST_DEVICE: &str = "test-device";

pub fn ck_bin() -> &'static str {
    env!("CARGO_BIN_EXE_ck")
}

pub fn base_command(root: &Path, program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("TMPDIR", root)
        .env("GIT_CONFIG_NOSYSTEM", "1");

    command
}

pub fn ck_command(root: &Path) -> Command {
    base_command(root, ck_bin())
}

pub struct Finished {
    pub output: Output,
    pub timed_out: bool,
}

fn spawn_in_new_session(command: &mut Command) -> Child {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }

            Ok(())
        });
    }

    command.spawn().expect("cannot spawn the command")
}

fn kill_group(pid: u32) {
    // The external kill(1) here does not reliably deliver to a process group,
    // so signal the group directly.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

pub fn run_with_timeout(command: &mut Command, secs: u64) -> Finished {
    let mut child = spawn_in_new_session(command);
    let pid = child.id();
    let stdout = child.stdout.take().expect("stdout pipe");
    let stderr = child.stderr.take().expect("stderr pipe");
    let (sender, receiver) = mpsc::channel();

    let pipes: Vec<(bool, Box<dyn Read + Send>)> =
        vec![(true, Box::new(stdout)), (false, Box::new(stderr))];
    for (is_stdout, mut pipe) in pipes {
        let sender = sender.clone();
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            let _ = sender.send((is_stdout, buffer));
        });
    }
    drop(sender);

    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut readers = 0;
    let mut status = None;
    let mut timed_out = false;

    loop {
        if status.is_none() {
            status = child.try_wait().expect("cannot poll the command");
        }
        if status.is_some() && readers == 2 {
            break;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            kill_group(pid);
            status = Some(child.wait().expect("cannot reap the command"));
            let reader_deadline = Instant::now() + Duration::from_secs(2);
            while readers < 2 {
                let remaining = reader_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match receiver.recv_timeout(remaining) {
                    Ok((is_stdout, buffer)) => {
                        if is_stdout {
                            out = buffer;
                        } else {
                            err = buffer;
                        }
                        readers += 1;
                    }
                    Err(_) => break,
                }
            }
            break;
        }

        if readers < 2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(remaining.min(Duration::from_millis(20))) {
                Ok((is_stdout, buffer)) => {
                    if is_stdout {
                        out = buffer;
                    } else {
                        err = buffer;
                    }
                    readers += 1;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    readers = 2;
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    let status = match status {
        Some(status) => status,
        None => child.wait().expect("cannot reap the command"),
    };

    Finished {
        output: Output {
            status,
            stdout: out,
            stderr: err,
        },
        timed_out,
    }
}

pub struct TestServer {
    temp: tempfile::TempDir,
    db: PathBuf,
    token: String,
    url: String,
    port: u16,
    child: Child,
}

impl TestServer {
    pub fn start() -> TestServer {
        let temp = tempfile::tempdir().expect("cannot create the test directory");
        let db = temp.path().join("ck.db");
        let token = raw_device_add(temp.path(), &db, TEST_DEVICE);

        let mut command = ck_command(temp.path());
        command
            .args(["serve", "--db"])
            .arg(&db)
            .args(["--listen", "127.0.0.1:0"])
            .stderr(Stdio::null());
        let mut child = spawn_in_new_session(&mut command);
        let stdout = child.stdout.take().expect("server stdout");
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        let url = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(remaining) {
                Ok(line) if line.starts_with("listening on ") => {
                    break line["listening on ".len()..].trim().to_string();
                }
                Ok(_) => continue,
                Err(_) => {
                    kill_group(child.id());
                    let _ = child.wait();
                    panic!("the server did not report a listening address");
                }
            }
        };
        let port = url
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .expect("a port in the server URL");

        TestServer {
            temp,
            db,
            token,
            url,
            port,
            child,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn db_path(&self) -> &Path {
        &self.db
    }

    pub fn root(&self) -> &Path {
        self.temp.path()
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn store(&self) -> ck::store::Store {
        ck::store::Store::open(&self.db).expect("cannot open the test store")
    }

    pub fn add_device(&self, name: &str) -> String {
        raw_device_add(self.root(), &self.db, name)
    }

    pub fn revoke_device(&self, name: &str) {
        let mut command = ck_command(self.root());
        command
            .args(["device", "revoke", name, "--db"])
            .arg(&self.db);
        let finished = run_with_timeout(&mut command, 20);

        assert!(!finished.timed_out, "device revoke timed out");
        assert!(
            finished.output.status.success(),
            "device revoke failed: {}",
            String::from_utf8_lossy(&finished.output.stderr)
        );
    }

    pub fn ck(&self, args: &[&str]) -> Output {
        let mut command = ck_command(self.root());
        command.args(args);

        finish(command, "ck")
    }

    pub fn ck_db(&self, args: &[&str]) -> Output {
        let mut command = ck_command(self.root());
        command.args(args).arg("--db").arg(&self.db);

        finish(command, "ck")
    }

    pub fn ck_at(&self, cwd: &Path, args: &[&str]) -> Output {
        let mut command = ck_command(self.root());
        command.current_dir(cwd).args(args);

        finish(command, "ck")
    }

    pub fn api(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, String) {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .into();
        let url = format!("{}{}", self.url, path);
        let authorization = token.map(|token| format!("Bearer {token}"));
        let response = if method == "GET" {
            let mut request = agent.get(&url);
            if let Some(value) = &authorization {
                request = request.header("Authorization", value.clone());
            }
            request.call()
        } else {
            let mut request = match method {
                "POST" => agent.post(&url),
                "PUT" => agent.put(&url),
                other => panic!("unsupported test HTTP method {other}"),
            };
            if let Some(value) = &authorization {
                request = request.header("Authorization", value.clone());
            }
            match body {
                Some(body) => request.send_json(body),
                None => request.send_empty(),
            }
        };
        let mut response =
            response.unwrap_or_else(|error| panic!("{method} {url} failed: {error}"));
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .read_to_string()
            .expect("cannot read the response body");

        (status, text)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        kill_group(self.child.id());
        let _ = self.child.wait();
    }
}

fn raw_device_add(root: &Path, db: &Path, name: &str) -> String {
    let mut command = ck_command(root);
    command.args(["device", "add", name, "--db"]).arg(db);
    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out, "device add timed out");
    assert!(
        finished.output.status.success(),
        "device add failed: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );

    String::from_utf8(finished.output.stdout)
        .expect("a UTF-8 token")
        .trim()
        .to_string()
}

fn finish(mut command: Command, label: &str) -> Output {
    let finished = run_with_timeout(&mut command, 20);

    assert!(
        !finished.timed_out,
        "{label} timed out: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );

    finished.output
}

#[allow(dead_code)]
pub fn seed_record(
    store: &mut ck::store::Store,
    title: &str,
    body: &str,
    scope: &str,
) -> ck::store::StoredRecord {
    let content = RecordContent {
        kind: "fact".to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: scope.to_string(),
        valid_from: None,
        valid_until: None,
    };
    let state = RecordState::new_from_client(content, "seed", ck::model::now());
    let change = Change {
        action: Action::Add,
        device: Some("seed".to_string()),
        restored_from: None,
    };

    store
        .create_record(state, &change)
        .expect("cannot seed a record")
}
