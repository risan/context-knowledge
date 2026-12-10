mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use ck::model::{Action, Change, RecordContent, RecordState, Source, Status, now};
use common::{OWNER_PASSWORD, TestServer, ck_command, run_with_timeout};
use serde_json::Value;

fn parsed(text: &[u8]) -> Value {
    serde_json::from_slice(text)
        .unwrap_or_else(|error| panic!("bad JSON {:?}: {error}", String::from_utf8_lossy(text)))
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn content(title: &str, body: &str) -> RecordContent {
    RecordContent {
        kind: "fact".to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: "global".to_string(),
        valid_from: None,
        valid_until: None,
    }
}

fn seed(
    server: &TestServer,
    content: RecordContent,
    status: Status,
    sources: Vec<Source>,
) -> ck::store::StoredRecord {
    let mut store = server.store();
    let state = RecordState {
        content,
        status,
        sources,
        links: Vec::new(),
    };

    store
        .create_record(
            state,
            &Change {
                action: Action::Add,
                device: Some("seed".to_string()),
                restored_from: None,
            },
        )
        .expect("cannot seed a record")
}

fn seed_confirmed(server: &TestServer, title: &str, body: &str) -> ck::store::StoredRecord {
    let record = seed(
        server,
        content(title, body),
        Status::Unverified,
        vec![Source::Client {
            device: "seed".to_string(),
            added_at: now(),
        }],
    );
    let mut store = server.store();
    let head = store.get_record(&record.id).unwrap().unwrap();
    let state = head.state.owner_confirm(Some("checked".to_string()), now());
    store
        .write_version(
            &record.id,
            head.version,
            state,
            &Change {
                action: Action::Confirm,
                device: Some("owner".to_string()),
                restored_from: None,
            },
        )
        .unwrap();

    record
}

fn add_record(server: &TestServer, body: &str) -> String {
    let output = server.ck(
        server.root(),
        &[
            "add", "--global", "--kind", "fact", "--title", "T", "--body", body,
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    stdout_of(&output).split(' ').next().unwrap().to_string()
}

fn get_json(server: &TestServer, id: &str) -> Value {
    let output = server.ck(server.root(), &["get", id, "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    parsed(&output.stdout)
}

fn ck_command_for(server: &TestServer, cwd: &Path, args: &[&str]) -> Command {
    let mut command = ck_command(server.root());
    command
        .current_dir(cwd)
        .args(args)
        .env("CK_SERVER", server.url())
        .env("CK_TOKEN", server.token());

    command
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&path, permissions).unwrap();

    path
}

fn run_edit(server: &TestServer, id: &str, editor: &Path) -> std::process::Output {
    let mut command = ck_command_for(server, server.root(), &["edit", id]);
    command.env("EDITOR", editor);
    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out, "edit timed out");

    finished.output
}

// A killed process whose parent is gone stays a zombie until the namespace's
// init reaps it; under `unshare -p`, init can be `cargo`, which never does.
fn process_is_running(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.trim_start().chars().next());

    !matches!(state, Some('Z') | Some('X') | None)
}

fn wait_gone(pid: u32, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !process_is_running(pid) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} {pid} survived the kill");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn read_pid(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(Ok(pid)) = std::fs::read_to_string(path).map(|text| text.trim().parse()) {
            return pid;
        }
        assert!(Instant::now() < deadline, "no editor pid was written");

        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn edit_saves_new_version_with_same_id_and_sources_then_restore() {
    let server = TestServer::start();
    let id = add_record(&server, "alpha");
    let before = get_json(&server, &id);

    let mut command = ck_command_for(&server, server.root(), &["edit", &id]);
    command.env("EDITOR", "sed -i s/alpha/beta/");
    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out);
    assert_eq!(
        finished.output.status.code(),
        Some(0),
        "{}",
        stderr_of(&finished.output)
    );

    let after = get_json(&server, &id);
    assert_eq!(after["id"], id.as_str());
    assert_eq!(after["body"], "beta");
    assert_eq!(after["sources"], before["sources"]);

    let run = server.ck_tty(server.root(), &["restore", &id, "1"], &[OWNER_PASSWORD]);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    let restored = get_json(&server, &id);
    assert_eq!(restored["body"], "alpha");
    assert_eq!(restored["version"], 3);
}

#[test]
fn edit_without_change_creates_no_version() {
    let server = TestServer::start();
    let id = add_record(&server, "alpha");

    let output = run_edit(&server, &id, Path::new("true"));

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(stdout_of(&output).trim(), "no change");
    assert_eq!(get_json(&server, &id)["version"], 1);
    let leftovers: Vec<String> = std::fs::read_dir(server.root())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with("ck-edit-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn edit_from_a_stale_version_is_rejected_and_kept() {
    let server = TestServer::start();
    let id = add_record(&server, "alpha");
    let script = write_script(
        server.root(),
        "stale-editor.sh",
        "EDITOR=\"sed -i s/alpha/first/\" \"$CK_BIN\" edit \"$CK_ID\" || exit 1\n\
         sed -i s/alpha/second/ \"$1\"",
    );

    let mut command = ck_command_for(&server, server.root(), &["edit", &id]);
    command
        .env("EDITOR", &script)
        .env("CK_BIN", env!("CARGO_BIN_EXE_ck"))
        .env("CK_ID", &id);
    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out);
    assert_eq!(
        finished.output.status.code(),
        Some(2),
        "{}",
        stderr_of(&finished.output)
    );
    let stderr = stderr_of(&finished.output);
    assert!(stderr.contains("version conflict"), "{stderr}");
    let path = stderr
        .split("kept at ")
        .nth(1)
        .and_then(|rest| rest.split(" (server").next())
        .expect("a kept file path")
        .to_string();
    let kept = std::fs::read_to_string(&path).expect("the kept file");
    assert!(kept.contains("second"), "{kept}");
    assert_eq!(get_json(&server, &id)["version"], 2);
    assert_eq!(get_json(&server, &id)["body"], "first");
}

#[test]
fn edit_of_confirmed_claim_becomes_unverified() {
    let server = TestServer::start();
    let record = seed_confirmed(&server, "T", "alpha");
    let script = write_script(
        server.root(),
        "body-editor.sh",
        "sed -i s/alpha/beta/ \"$1\"",
    );

    let output = run_edit(&server, &record.id, &script);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let body = get_json(&server, &record.id);
    assert_eq!(body["body"], "beta");
    assert_eq!(body["status"], "unverified");
}

#[test]
fn edit_of_aliases_only_keeps_confirmed() {
    let server = TestServer::start();
    let record = seed_confirmed(&server, "T", "alpha");
    let script = write_script(
        server.root(),
        "alias-editor.sh",
        "sed -i 's/aliases = \\[\\]/aliases = [\"extra\"]/' \"$1\"",
    );

    let output = run_edit(&server, &record.id, &script);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let body = get_json(&server, &record.id);
    assert_eq!(body["aliases"], serde_json::json!(["extra"]));
    assert_eq!(body["status"], "confirmed");
}

#[test]
fn edit_parse_error_keeps_file_and_exits_2() {
    let server = TestServer::start();
    let id = add_record(&server, "alpha");

    let output = run_edit(&server, &id, Path::new("truncate -s 0"));

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("ck-edit-"), "{stderr}");
    let path = stderr
        .split("kept at ")
        .nth(1)
        .expect("a kept file path")
        .trim();
    assert!(Path::new(path).exists(), "{stderr}");
    assert_eq!(get_json(&server, &id)["version"], 1);
}

#[test]
fn edit_editor_failure_exits_2() {
    let server = TestServer::start();
    let id = add_record(&server, "alpha");

    let output = run_edit(&server, &id, Path::new("false"));

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert!(
        stderr_of(&output).contains("editor exited"),
        "{}",
        stderr_of(&output)
    );
    assert_eq!(get_json(&server, &id)["version"], 1);
}

#[test]
fn edit_unknown_id_exits_1() {
    let server = TestServer::start();

    let output = server.ck(server.root(), &["edit", "0000000000"]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr_of(&output));
    assert!(stderr_of(&output).contains("0000000000"));
}

#[test]
fn hanging_editor_is_killed_with_its_group() {
    let server = TestServer::start();
    let id = add_record(&server, "alpha");
    let script = write_script(
        server.root(),
        "hanging-editor.sh",
        "sleep 30 &\necho $! > \"$TMPDIR/editor.pid\"\nwait",
    );
    let mut command = ck_command_for(&server, server.root(), &["edit", &id]);
    command.env("EDITOR", &script);

    let started = Instant::now();
    let finished = run_with_timeout(&mut command, 2);

    assert!(finished.timed_out);
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid = read_pid(&server.root().join("editor.pid"));
    wait_gone(pid, "the editor's sleep");
    assert_eq!(get_json(&server, &id)["version"], 1);
}

#[test]
fn backgrounded_editor_child_does_not_hang_the_harness() {
    let server = TestServer::start();
    let id = add_record(&server, "alpha");
    let script = write_script(
        server.root(),
        "background-editor.sh",
        "sleep 30 &\necho $! > \"$TMPDIR/editor.pid\"\nexit 0",
    );
    let mut command = ck_command_for(&server, server.root(), &["edit", &id]);
    command.env("EDITOR", &script);

    let started = Instant::now();
    let finished = run_with_timeout(&mut command, 2);

    assert!(finished.timed_out);
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid = read_pid(&server.root().join("editor.pid"));
    wait_gone(pid, "the background sleeper");
}
