use std::path::PathBuf;
use std::time::Duration;

use ck::model::{Author, Harness, Turn};
use ck::store::Store;
use ck::store::sessions::SessionMeta;
use jiff::Timestamp;
use serde_json::{Value, json};

use super::TEST_DEVICE;

fn meta(harness: Harness, id: &str, repo: Option<&str>, started_at: Timestamp) -> SessionMeta {
    SessionMeta {
        harness,
        native_id: id.to_string(),
        parent: None,
        cwd: format!("/work/{id}"),
        repo: repo.map(str::to_string),
        started_at,
    }
}

fn turns(turns: &[(Author, Option<Timestamp>, &str)]) -> Vec<Turn> {
    turns
        .iter()
        .map(|(author, at, text)| Turn {
            author: *author,
            at: *at,
            text: text.to_string(),
        })
        .collect()
}

/// Seeds a session through the store; there is no public way to read its
/// `sessions.seq` back.
pub fn seed_session(
    store: &mut Store,
    harness: Harness,
    id: &str,
    repo: Option<&str>,
    turns_in: &[(Author, Option<Timestamp>, &str)],
) {
    let started_at = turns_in
        .first()
        .and_then(|turn| turn.1)
        .unwrap_or_else(ck::model::now);
    let meta = meta(harness, id, repo, started_at);
    store
        .append_turns(TEST_DEVICE, &meta, 0, &turns(turns_in), ck::model::now())
        .expect("cannot seed the session");
}

/// Seeds a sub-agent session: one stored with the parent session `parent`.
pub fn seed_child_session(
    store: &mut Store,
    harness: Harness,
    id: &str,
    parent: &str,
    turns_in: &[(Author, Option<Timestamp>, &str)],
) {
    let started_at = turns_in
        .first()
        .and_then(|turn| turn.1)
        .unwrap_or_else(ck::model::now);
    let meta = SessionMeta {
        parent: Some(parent.to_string()),
        ..meta(harness, id, None, started_at)
    };
    store
        .append_turns(TEST_DEVICE, &meta, 0, &turns(turns_in), ck::model::now())
        .expect("cannot seed the sub-agent session");
}

pub fn append_session(
    store: &mut Store,
    harness: Harness,
    id: &str,
    first_turn: i64,
    turns_in: &[(Author, Option<Timestamp>, &str)],
) {
    let started_at = turns_in
        .first()
        .and_then(|turn| turn.1)
        .unwrap_or_else(ck::model::now);
    let meta = meta(harness, id, None, started_at);
    store
        .append_turns(
            TEST_DEVICE,
            &meta,
            first_turn,
            &turns(turns_in),
            ck::model::now(),
        )
        .expect("cannot append to the session");
}

pub fn quote_json(turn: i64, text: &str, states_fact: bool) -> Value {
    json!({"turn": turn, "text": text, "states_fact": states_fact})
}

pub fn finding_json(kind: &str, title: &str, body: &str, quotes: Value) -> Value {
    json!({
        "kind": kind,
        "title": title,
        "body": body,
        "aliases": [],
        "valid_from": null,
        "valid_until": null,
        "links": [],
        "quotes": quotes,
    })
}

pub fn extract_json(summary: &str, findings: Value) -> String {
    json!({"summary": summary, "findings": findings}).to_string()
}

pub fn decision_json(finding: usize, relation: &str, record: Option<&str>) -> Value {
    json!({"finding": finding, "relation": relation, "record": record})
}

pub fn judge_json(decisions: Value) -> String {
    json!({"decisions": decisions}).to_string()
}

pub struct FakeRequest {
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

type DynamicAnswer = Box<dyn Fn(&Value) -> String + Send + 'static>;

enum Answer {
    Content(String),
    Dynamic(DynamicAnswer),
}

struct Rule {
    needle: String,
    answer: Answer,
}

struct FakeState {
    rules: std::sync::Mutex<Vec<Rule>>,
    status: std::sync::Mutex<Option<(u16, String)>>,
    delay: std::sync::Mutex<Duration>,
    requests: std::sync::Mutex<Vec<FakeRequest>>,
    stop: std::sync::atomic::AtomicBool,
    /// Requests being answered now, and the most ever at once.
    in_flight: std::sync::Mutex<(usize, usize)>,
}

pub struct FakeProvider {
    port: u16,
    state: std::sync::Arc<FakeState>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn completion(content: &str) -> String {
    json!({
        "id": "fake",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": "stop",
        }],
    })
    .to_string()
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn serve(mut stream: std::net::TcpStream, state: &FakeState) {
    use std::io::Read;

    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
        }
        if let Some(end) = find_header_end(&buffer) {
            break end;
        }
        if buffer.len() > 1_000_000 {
            return;
        }
    };
    let headers_text = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut headers = Vec::new();
    for line in headers_text.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let content_length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buffer.len() < body_start + content_length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
        }
    }
    let end = (body_start + content_length).min(buffer.len());
    let body: Value = serde_json::from_slice(&buffer[body_start..end]).unwrap_or(Value::Null);
    state.requests.lock().unwrap().push(FakeRequest {
        headers,
        body: body.clone(),
    });
    {
        let mut gauge = state.in_flight.lock().unwrap();
        gauge.0 += 1;
        gauge.1 = gauge.1.max(gauge.0);
    }
    answer_request(stream, state, &body);
    state.in_flight.lock().unwrap().0 -= 1;
}

fn answer_request(mut stream: std::net::TcpStream, state: &FakeState, body: &Value) {
    use std::io::Write;

    let delay = *state.delay.lock().unwrap();
    if !delay.is_zero() {
        std::thread::sleep(delay);
    }

    let status = state.status.lock().unwrap().clone();
    let (code, text) = match status {
        Some(status) => status,
        None => {
            let system = body["messages"][0]["content"].as_str().unwrap_or("");
            let user = body["messages"][1]["content"].as_str().unwrap_or("");
            let rules = state.rules.lock().unwrap();
            let mut answer = None;
            for rule in rules.iter() {
                if system.contains(&rule.needle) || user.contains(&rule.needle) {
                    answer = Some(match &rule.answer {
                        Answer::Content(content) => content.clone(),
                        Answer::Dynamic(dynamic) => {
                            let parsed = serde_json::from_str(user).unwrap_or_else(|_| json!(user));
                            dynamic(&parsed)
                        }
                    });
                    break;
                }
            }
            match answer {
                Some(content) => (200, completion(&content)),
                None => (
                    500,
                    r#"{"error":{"message":"no fake response"}}"#.to_string(),
                ),
            }
        }
    };
    let response = format!(
        "HTTP/1.1 {code} Fake\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

impl FakeProvider {
    pub fn start() -> FakeProvider {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("cannot bind the fake");
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = std::sync::Arc::new(FakeState {
            rules: std::sync::Mutex::new(Vec::new()),
            status: std::sync::Mutex::new(None),
            delay: std::sync::Mutex::new(Duration::ZERO),
            requests: std::sync::Mutex::new(Vec::new()),
            stop: std::sync::atomic::AtomicBool::new(false),
            in_flight: std::sync::Mutex::new((0, 0)),
        });
        let thread_state = std::sync::Arc::clone(&state);
        // One thread per connection, so parallel steps are answered in parallel.
        let thread = std::thread::spawn(move || {
            while !thread_state.stop.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = std::sync::Arc::clone(&thread_state);
                        std::thread::spawn(move || serve(stream, &state));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeProvider {
            port,
            state,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn on(&self, needle: &str, content: &str) {
        self.state.rules.lock().unwrap().push(Rule {
            needle: needle.to_string(),
            answer: Answer::Content(content.to_string()),
        });
    }

    pub fn on_with(&self, needle: &str, answer: impl Fn(&Value) -> String + Send + 'static) {
        self.state.rules.lock().unwrap().push(Rule {
            needle: needle.to_string(),
            answer: Answer::Dynamic(Box::new(answer)),
        });
    }

    pub fn on_judge_all_new(&self) {
        self.on_with(ck::extract::prompt::JUDGE_MARKER, |user: &Value| {
            let findings = user["findings"].as_array().cloned().unwrap_or_default();
            let decisions: Vec<Value> = findings
                .iter()
                .map(|item| {
                    json!({
                        "finding": item["finding"],
                        "relation": "new",
                        "record": null,
                    })
                })
                .collect();

            json!({"decisions": decisions}).to_string()
        });
    }

    pub fn set_status(&self, status: Option<(u16, String)>) {
        *self.state.status.lock().unwrap() = status;
    }

    pub fn set_delay(&self, delay: Duration) {
        *self.state.delay.lock().unwrap() = delay;
    }

    pub fn requests(&self) -> Vec<FakeRequest> {
        self.state.requests.lock().unwrap().clone()
    }

    pub fn max_in_flight(&self) -> usize {
        self.state.in_flight.lock().unwrap().1
    }
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        self.state
            .stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Clone for FakeRequest {
    fn clone(&self) -> FakeRequest {
        FakeRequest {
            headers: self.headers.clone(),
            body: self.body.clone(),
        }
    }
}

pub struct StubCli {
    dir: PathBuf,
    path: PathBuf,
    kind: String,
}

/// The conversation id an agy stub's answer names.
pub const AGY_CONVERSATION: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";

const STUB_SCRIPT: &str = r#"#!/bin/sh
d="__STATE__"
n=0
if [ -f "$d/count" ]; then n=$(cat "$d/count"); fi
n=$((n + 1))
echo "$n" > "$d/count"
printf '%s\n' "$@" > "$d/argv.$n"
pwd > "$d/cwd.$n"
env > "$d/env.$n"
echo $$ > "$d/pid.$n"
cat > "$d/stdin.$n"
if [ -d .agents/agents ]; then cat .agents/agents/*.md > "$d/agent.$n"; fi
if [ -f "$d/stderr" ]; then cat "$d/stderr" >&2; fi
if [ -f "$d/sleep" ]; then exec sleep "$(cat "$d/sleep")"; fi
if [ -f "$d/bgsleep" ]; then sleep "$(cat "$d/bgsleep")" & echo $! > "$d/bgpid.$n"; exit 0; fi
if [ -f "$d/out.$n" ]; then out="$d/out.$n"; else out="$d/out.default"; fi
if [ "__KIND__" = "claude" ] || [ "__KIND__" = "agy" ]; then
  if [ -f "$out" ]; then cat "$out"; fi
else
  prev=""
  target=""
  for arg in "$@"; do
    if [ "$prev" = "-o" ]; then target="$arg"; fi
    prev="$arg"
  done
  if [ -f "$out" ]; then cp "$out" "$target"; fi
fi
if [ -f "$d/exit" ]; then exit "$(cat "$d/exit")"; fi
exit 0
"#;

impl StubCli {
    pub fn install(bin: &std::path::Path, kind: &str) -> StubCli {
        use std::os::unix::fs::PermissionsExt;

        std::fs::create_dir_all(bin).expect("cannot create the stub bin");
        let dir = bin.join(format!("{kind}.d"));
        std::fs::create_dir_all(&dir).expect("cannot create the stub state dir");
        let path = bin.join(kind);
        let script = STUB_SCRIPT
            .replace("__STATE__", &dir.display().to_string())
            .replace("__KIND__", kind);
        std::fs::write(&path, script).expect("cannot write the stub");
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();

        StubCli {
            dir,
            path,
            kind: kind.to_string(),
        }
    }

    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    fn envelope(&self, content: &str) -> String {
        match self.kind.as_str() {
            "claude" => json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "result": content,
            })
            .to_string(),
            // agy's stream-json output: init, the answer's deltas, then result.
            "agy" => [
                json!({"event": "init", "conversation_id": AGY_CONVERSATION,
                       "init": {"agent": "ck-step", "tools": [], "permission_mode": "strict"}}),
                json!({"event": "step_update", "step_update": {
                       "conversation_id": AGY_CONVERSATION, "step_index": 1, "state": "DONE",
                       "step_type": "agent_response", "text_delta": content}}),
                json!({"event": "result", "result": {
                       "conversation_id": AGY_CONVERSATION, "status": "SUCCESS",
                       "response": content, "num_turns": 1}}),
            ]
            .map(|event| format!("{event}\n"))
            .concat(),
            _ => content.to_string(),
        }
    }

    pub fn respond(&self, content: &str) {
        std::fs::write(self.dir.join("out.default"), self.envelope(content)).unwrap();
    }

    pub fn respond_raw(&self, content: &str) {
        std::fs::write(self.dir.join("out.default"), content).unwrap();
    }

    pub fn respond_nth(&self, call: usize, content: &str) {
        std::fs::write(self.dir.join(format!("out.{call}")), self.envelope(content)).unwrap();
    }

    pub fn set_sleep(&self, secs: u64) {
        std::fs::write(self.dir.join("sleep"), secs.to_string()).unwrap();
    }

    pub fn set_background_sleep(&self, secs: u64) {
        std::fs::write(self.dir.join("bgsleep"), secs.to_string()).unwrap();
    }

    pub fn set_exit(&self, code: u8) {
        std::fs::write(self.dir.join("exit"), code.to_string()).unwrap();
    }

    pub fn set_stderr(&self, text: &str) {
        std::fs::write(self.dir.join("stderr"), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    pub fn calls(&self) -> usize {
        self.read("count").trim().parse().unwrap_or(0)
    }

    pub fn argv(&self, call: usize) -> Vec<String> {
        self.read(&format!("argv.{call}"))
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub fn cwd(&self, call: usize) -> String {
        self.read(&format!("cwd.{call}")).trim().to_string()
    }

    pub fn env(&self, call: usize) -> String {
        self.read(&format!("env.{call}"))
    }

    pub fn pid(&self, call: usize) -> u32 {
        self.read(&format!("pid.{call}"))
            .trim()
            .parse()
            .unwrap_or(0)
    }

    pub fn stdin(&self, call: usize) -> String {
        self.read(&format!("stdin.{call}"))
    }

    /// The agent files in the run's `.agents/agents`, as the call saw them.
    pub fn agent(&self, call: usize) -> String {
        self.read(&format!("agent.{call}"))
    }

    pub fn bgpid(&self, call: usize) -> u32 {
        self.read(&format!("bgpid.{call}"))
            .trim()
            .parse()
            .unwrap_or(0)
    }
}

pub fn deepseek_config(fake: &FakeProvider, extra: &str) -> String {
    format!(
        "[providers.fake]\nkind = \"deepseek\"\nbase_url = \"{}\"\napi_key = \"sk-test-0123456789abcdefghij\"\n[jobs]\nsettle_minutes = 0\npoll_secs = 1\n{extra}",
        fake.url()
    )
}
