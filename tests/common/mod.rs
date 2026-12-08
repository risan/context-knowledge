#![allow(dead_code)]

pub mod consolidation;
pub mod embedding;
pub mod portable;
pub mod provider;
pub mod proxy;
pub mod sessions;
pub mod web;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ck::model::{Action, Change, RecordContent, RecordState};
use serde_json::Value;

pub const TEST_DEVICE: &str = "test-device";
pub const OWNER_PASSWORD: &str = "correct horse battery";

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

fn spawn_in_new_session(command: &mut Command, stdin_text: Option<&str>) -> Child {
    command
        .stdin(if stdin_text.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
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

    let mut child = command.spawn().expect("cannot spawn the command");
    if let (Some(text), Some(mut stdin)) = (stdin_text, child.stdin.take()) {
        let _ = stdin.write_all(text.as_bytes());
    }

    child
}

fn kill_group(pid: u32) {
    // Never shell out to kill(1) here: procps-ng 4.0.4 parses `kill -KILL -12345`
    // as `kill(-1, SIGKILL)` and kills every process of the user. A group of 0 or 1
    // would also signal far more than the child's group.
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

pub fn run_with_timeout(command: &mut Command, secs: u64) -> Finished {
    run_with_timeout_stdin(command, secs, None)
}

pub fn run_with_timeout_stdin(
    command: &mut Command,
    secs: u64,
    stdin_text: Option<&str>,
) -> Finished {
    let mut child = spawn_in_new_session(command, stdin_text);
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
    running: bool,
}

impl TestServer {
    pub fn start() -> TestServer {
        TestServer::start_with_owner(true)
    }

    pub fn start_without_owner_password() -> TestServer {
        TestServer::start_with_owner(false)
    }

    pub fn start_with_config(server_toml: &str) -> TestServer {
        TestServer::build(true, Some(server_toml))
    }

    fn start_with_owner(with_owner: bool) -> TestServer {
        TestServer::build(with_owner, None)
    }

    fn build(with_owner: bool, server_toml: Option<&str>) -> TestServer {
        let temp = tempfile::tempdir().expect("cannot create the test directory");
        if let Some(text) = server_toml {
            let path = temp.path().join("config").join("ck").join("server.toml");
            std::fs::create_dir_all(path.parent().unwrap()).expect("cannot create the config dir");
            std::fs::write(&path, text).expect("cannot write the server config");
        }
        let db = temp.path().join("ck.db");
        let token = raw_device_add(temp.path(), &db, TEST_DEVICE);
        if with_owner {
            let mut store = ck::store::Store::open(&db).expect("cannot open the test store");
            let hash = ck::owner::hash_password(OWNER_PASSWORD).expect("cannot hash the password");

            store
                .set_owner_password_hash(&hash)
                .expect("cannot set the owner password");
        }

        let (child, url, port) = spawn_server(temp.path(), &db);

        TestServer {
            temp,
            db,
            token,
            url,
            port,
            child,
            running: true,
        }
    }

    pub fn stop(&mut self) {
        if !self.running {
            return;
        }
        kill_group(self.child.id());
        let _ = self.child.wait();
        self.running = false;
    }

    /// Stops the server with SIGTERM so it flushes pending usage counts.
    pub fn terminate(&mut self) {
        if !self.running {
            return;
        }
        let Ok(pid) = libc::pid_t::try_from(self.child.id()) else {
            self.stop();

            return;
        };
        if pid <= 1 {
            self.stop();

            return;
        }
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    self.running = false;

                    return;
                }
                Ok(None) => {}
                Err(_) => break,
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.stop();
    }

    pub fn restart(&mut self) {
        self.stop();
        let (child, url, port) = spawn_server(self.temp.path(), &self.db);
        self.child = child;
        self.url = url;
        self.port = port;
        self.running = true;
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

    pub fn ck_db(&self, args: &[&str]) -> Output {
        let mut command = ck_command(self.root());
        command.args(args).arg("--db").arg(&self.db);

        finish(command, "ck")
    }

    pub fn ck(&self, cwd: &Path, args: &[&str]) -> Output {
        self.ck_with(cwd, args, &[], None)
    }

    pub fn ck_with(
        &self,
        cwd: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        stdin: Option<&str>,
    ) -> Output {
        let mut command = ck_command(self.root());
        command
            .current_dir(cwd)
            .args(args)
            .env("CK_SERVER", &self.url)
            .env("CK_TOKEN", &self.token);
        for (key, value) in env {
            command.env(key, value);
        }

        finish_stdin(command, "ck", stdin)
    }

    pub fn ck_tty(&self, cwd: &Path, args: &[&str], typed: &[&str]) -> TtyRun {
        let mut env = test_env(self.root());
        env.push(("CK_SERVER".to_string(), self.url.clone()));
        env.push(("CK_TOKEN".to_string(), self.token.clone()));
        let refs: Vec<(&str, &str)> = env
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();

        run_tty(ck_bin(), args, &refs, cwd, typed, 20)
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
        api_at(&self.url, method, path, token, body)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_server(root: &Path, db: &Path) -> (Child, String, u16) {
    let mut command = ck_command(root);
    command
        .args(["serve", "--db"])
        .arg(db)
        .args(["--listen", "127.0.0.1:0"])
        .stderr(Stdio::null());
    let mut child = spawn_in_new_session(&mut command, None);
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

    (child, url, port)
}

pub struct ServeProcess {
    child: Child,
    pub url: String,
}

impl Drop for ServeProcess {
    fn drop(&mut self) {
        kill_group(self.child.id());
        let _ = self.child.wait();
    }
}

/// Runs `ck serve` with `args` and waits for its listening line.
pub fn spawn_serve(root: &Path, args: &[&str]) -> ServeProcess {
    let mut command = ck_command(root);
    command.args(["serve"]).args(args).stderr(Stdio::null());
    let mut child = spawn_in_new_session(&mut command, None);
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

    ServeProcess { child, url }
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

fn finish(command: Command, label: &str) -> Output {
    finish_stdin(command, label, None)
}

fn finish_stdin(mut command: Command, label: &str, stdin: Option<&str>) -> Output {
    let finished = run_with_timeout_stdin(&mut command, 20, stdin);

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

pub fn api_at(
    url: &str,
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
    let target = format!("{url}{path}");
    let authorization = token.map(|token| format!("Bearer {token}"));
    let response = if method == "GET" {
        let mut request = agent.get(&target);
        if let Some(value) = &authorization {
            request = request.header("Authorization", value.clone());
        }
        request.call()
    } else {
        let mut request = match method {
            "POST" => agent.post(&target),
            "PUT" => agent.put(&target),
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
    let mut response = response.unwrap_or_else(|error| panic!("{method} {target} failed: {error}"));
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .read_to_string()
        .expect("cannot read the response body");

    (status, text)
}

pub fn test_env(root: &Path) -> Vec<(String, String)> {
    vec![
        ("HOME".to_string(), root.display().to_string()),
        (
            "XDG_CONFIG_HOME".to_string(),
            root.join("config").display().to_string(),
        ),
        (
            "XDG_DATA_HOME".to_string(),
            root.join("data").display().to_string(),
        ),
        ("TMPDIR".to_string(), root.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ]
}

pub struct TtyRun {
    pub exit_code: Option<u32>,
    pub output: String,
    pub timed_out: bool,
}

fn drain_output(receiver: &mpsc::Receiver<Vec<u8>>, output: &mut String, wait: Duration) -> bool {
    match receiver.recv_timeout(wait) {
        Ok(chunk) => {
            output.push_str(&String::from_utf8_lossy(&chunk));

            true
        }
        Err(_) => false,
    }
}

fn echo_is_off(master: &dyn portable_pty::MasterPty) -> bool {
    let Some(fd) = master.as_raw_fd() else {
        return false;
    };
    let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
    let result = unsafe { libc::tcgetattr(fd, termios.as_mut_ptr()) };
    if result != 0 {
        return false;
    }
    let termios = unsafe { termios.assume_init() };

    termios.c_lflag & libc::ECHO == 0
}

// The pty child leads its own session and process group, so killing the group
// also stops anything it started; then reap it.
fn stop_tty_child(
    child: &mut (dyn portable_pty::Child + Send + Sync),
) -> Option<portable_pty::ExitStatus> {
    match child.process_id() {
        Some(pid) => kill_group(pid),
        None => {
            let _ = child.kill();
        }
    }

    child.wait().ok()
}

pub fn run_tty(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    cwd: &Path,
    typed: &[&str],
    secs: u64,
) -> TtyRun {
    run_tty_cols(program, args, env, cwd, typed, secs, 80)
}

pub fn run_tty_cols(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    cwd: &Path,
    typed: &[&str],
    secs: u64,
    cols: u16,
) -> TtyRun {
    let pair = portable_pty::native_pty_system()
        .openpty(portable_pty::PtySize {
            rows: 24,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("cannot open a pty");
    let mut builder = portable_pty::CommandBuilder::new(program);
    builder.args(args);
    builder.env_clear();
    builder.env("PATH", std::env::var_os("PATH").unwrap_or_default());
    builder.env("TERM", "dumb");
    for (key, value) in env {
        builder.env(key, value);
    }
    builder.cwd(cwd);

    let mut child = pair
        .slave
        .spawn_command(builder)
        .expect("cannot spawn the command on the pty");
    drop(pair.slave);

    let master = pair.master;
    let mut writer = master.take_writer().expect("cannot write to the pty");
    let mut reader = master.try_clone_reader().expect("cannot read from the pty");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if sender.send(buffer[..count].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut output = String::new();
    for answer in typed {
        let seen = output.matches("password: ").count();
        let prompt_deadline = (Instant::now() + Duration::from_secs(10)).min(deadline);
        while output.matches("password: ").count() == seen {
            if Instant::now() >= prompt_deadline {
                stop_tty_child(child.as_mut());
                panic!("no password prompt appeared; output so far: {output}");
            }
            drain_output(&receiver, &mut output, Duration::from_millis(20));
        }

        let echo_deadline = (Instant::now() + Duration::from_secs(10)).min(deadline);
        while !echo_is_off(master.as_ref()) {
            if Instant::now() >= echo_deadline {
                stop_tty_child(child.as_mut());
                panic!("the pty kept echoing; output so far: {output}");
            }
            drain_output(&receiver, &mut output, Duration::from_millis(10));
        }

        let _ = writer.write_all(answer.as_bytes());
        let _ = writer.write_all(b"\r");
        let _ = writer.flush();
    }

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().expect("cannot poll the tty child") {
            break Some(status);
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break stop_tty_child(child.as_mut());
        }
        drain_output(&receiver, &mut output, Duration::from_millis(10));
    };

    // The reader thread holds a clone of the master, so it may never see EOF while
    // a descendant keeps the pty open; bound the drain instead of waiting for it.
    let drain_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let remaining = drain_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match receiver.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(chunk) => output.push_str(&String::from_utf8_lossy(&chunk)),
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    TtyRun {
        exit_code: status.map(|status| status.exit_code()),
        output,
        timed_out,
    }
}

pub fn git_repo(parent: &Path, name: &str, remote: Option<&str>) -> PathBuf {
    let path = parent.join(name);
    std::fs::create_dir_all(&path).expect("cannot create the git directory");

    let mut init = base_command(parent, "git");
    init.current_dir(&path).args(["init", "-q"]);
    let finished = run_with_timeout(&mut init, 20);
    assert!(
        finished.output.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );

    if let Some(remote) = remote {
        let mut add = base_command(parent, "git");
        add.current_dir(&path)
            .args(["remote", "add", "origin", remote]);
        let finished = run_with_timeout(&mut add, 20);
        assert!(
            finished.output.status.success(),
            "git remote add failed: {}",
            String::from_utf8_lossy(&finished.output.stderr)
        );
    }

    path
}

/// Polls every 100 ms until `check` passes, or panics with `what` on timeout.
pub fn wait_until(secs: u64, what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if check() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn free_port_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("cannot bind a free port");
    let port = listener
        .local_addr()
        .expect("cannot read the free port")
        .port();
    drop(listener);

    format!("http://127.0.0.1:{port}")
}
