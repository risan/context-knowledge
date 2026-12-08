//! A recording HTTP proxy in front of `TestServer`: it captures upload bodies,
//! can fail session uploads, and can run a hook before the first request to a
//! path is forwarded (D14).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

type Hook = Box<dyn FnOnce() + Send>;

struct ProxyState {
    upstream: String,
    bodies: Mutex<Vec<(String, Value)>>,
    fail_sessions: AtomicBool,
    hooks: Mutex<Vec<(String, Hook)>>,
    stop: AtomicBool,
}

pub struct RecordingProxy {
    port: u16,
    state: Arc<ProxyState>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn read_request(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
        }
        if let Some(end) = find_header_end(&buffer) {
            break end;
        }
        if buffer.len() > 4_000_000 {
            return None;
        }
    };
    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let content_length = headers
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buffer.len() < body_start + content_length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
        }
    }

    Some(buffer)
}

fn request_path(buffer: &[u8]) -> String {
    let text = String::from_utf8_lossy(buffer);
    let line = text.lines().next().unwrap_or("");
    line.split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .split('?')
        .next()
        .unwrap_or("/")
        .to_string()
}

fn request_body(buffer: &[u8]) -> Value {
    let Some(header_end) = find_header_end(buffer) else {
        return Value::Null;
    };
    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let content_length = headers
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let start = header_end + 4;
    let end = (start + content_length).min(buffer.len());
    serde_json::from_slice(&buffer[start..end]).unwrap_or(Value::Null)
}

fn forward(buffer: &[u8], state: &ProxyState, stream: &mut TcpStream) {
    let Ok(mut upstream) = TcpStream::connect(&state.upstream) else {
        return;
    };
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(10)));
    let Some(header_end) = find_header_end(buffer) else {
        return;
    };
    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = headers.lines();
    let request_line = lines.next().unwrap_or("").to_string();
    let mut request = format!("{request_line}\r\n");
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let name = line.split_once(':').map(|(name, _)| name).unwrap_or("");
        if name.eq_ignore_ascii_case("connection") {
            continue;
        }
        request.push_str(line);
        request.push_str("\r\n");
    }
    request.push_str("Connection: close\r\n\r\n");
    let mut bytes = request.into_bytes();
    bytes.extend_from_slice(&buffer[header_end + 4..]);
    let _ = upstream.write_all(&bytes);
    let mut response = Vec::new();
    let _ = upstream.read_to_end(&mut response);
    let _ = stream.write_all(&response);
}

fn fail(stream: &mut TcpStream) {
    let text = r#"{"error":"the recording proxy fails session uploads"}"#;
    let response = format!(
        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn serve(mut stream: TcpStream, state: &ProxyState) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Some(buffer) = read_request(&mut stream) else {
        return;
    };
    let path = request_path(&buffer);
    state
        .bodies
        .lock()
        .unwrap()
        .push((path.clone(), request_body(&buffer)));
    let hook = {
        let mut hooks = state.hooks.lock().unwrap();
        hooks
            .iter()
            .position(|(hook_path, _)| hook_path == &path)
            .map(|index| hooks.remove(index).1)
    };
    if let Some(hook) = hook {
        hook();
    }
    if state.fail_sessions.load(Ordering::SeqCst) && path == "/api/v1/sessions" {
        fail(&mut stream);

        return;
    }

    forward(&buffer, state, &mut stream);
}

impl RecordingProxy {
    pub fn start(upstream_url: &str) -> RecordingProxy {
        let listener = TcpListener::bind("127.0.0.1:0").expect("cannot bind the recording proxy");
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let upstream = upstream_url
            .trim_start_matches("http://")
            .to_string();
        let state = Arc::new(ProxyState {
            upstream,
            bodies: Mutex::new(Vec::new()),
            fail_sessions: AtomicBool::new(false),
            hooks: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
        });
        let thread_state = Arc::clone(&state);
        let thread = std::thread::spawn(move || {
            while !thread_state.stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => serve(stream, &thread_state),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        RecordingProxy {
            port,
            state,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn bodies(&self, path: &str) -> Vec<Value> {
        self.state
            .bodies
            .lock()
            .unwrap()
            .iter()
            .filter(|(body_path, _)| body_path == path)
            .map(|(_, body)| body.clone())
            .collect()
    }

    pub fn fail_sessions(&self, on: bool) {
        self.state.fail_sessions.store(on, Ordering::SeqCst);
    }

    /// Runs `hook` once, before forwarding the first request to `path`.
    pub fn on_first(&self, path: &str, hook: Hook) {
        self.state
            .hooks
            .lock()
            .unwrap()
            .push((path.to_string(), hook));
    }
}

impl Drop for RecordingProxy {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
