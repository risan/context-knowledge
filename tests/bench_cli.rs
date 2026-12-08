mod common;

use std::path::Path;

use common::{TestServer, ck_command, run_with_timeout, spawn_serve};

fn write_config(root: &Path, text: &str) -> std::path::PathBuf {
    let path = root.join("config").join("ck").join("server.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();

    path
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

#[test]
fn bench_smoke_run_measures_but_does_not_certify() {
    let temp = tempfile::tempdir().unwrap();
    let config = write_config(temp.path(), "[embedding]\nmodel = \"test-hash\"\n");
    let bench_dir = temp.path().join("bench");
    let mut prepare = ck_command(temp.path());
    prepare
        .args(["bench", "prepare", "--dir"])
        .arg(&bench_dir)
        .args(["--listen", "127.0.0.1:0", "--records", "300", "--config"])
        .arg(&config);
    let finished = run_with_timeout(&mut prepare, 120);
    assert!(!finished.timed_out, "bench prepare timed out");
    assert_eq!(
        finished.output.status.code(),
        Some(0),
        "{}",
        stderr_of(&finished.output)
    );
    let prepared = stdout_of(&finished.output);
    let token = prepared
        .lines()
        .find_map(|line| line.strip_prefix("device token: "))
        .expect("the token is printed")
        .to_string();

    let server = spawn_serve(
        temp.path(),
        &["--config", bench_dir.join("server.toml").to_str().unwrap()],
    );
    let searches = ck::eval::questions().unwrap().questions.len().to_string();
    let mut run = ck_command(temp.path());
    run.args([
        "bench",
        "run",
        "--searches",
        &searches,
        "--step-secs",
        "1",
        "--findings",
        "2",
    ])
    .env("CK_SERVER", &server.url)
    .env("CK_TOKEN", &token);
    let finished = run_with_timeout(&mut run, 180);
    assert!(!finished.timed_out, "bench run timed out");
    let output = stdout_of(&finished.output);
    assert_eq!(finished.output.status.code(), Some(1), "{output}");

    assert!(
        output.contains(&format!("searches: {searches} (0 errors")),
        "{output}"
    );
    assert!(output.contains("p50 "), "{output}");
    assert!(output.contains("p95 "), "{output}");
    assert!(output.contains("peak "), "{output}");
    assert!(output.contains("(0 worker errors)"), "{output}");
    assert!(output.contains("submits with"), "{output}");
    assert!(output.contains("job running at the end: yes"), "{output}");
    assert!(output.contains("failed jobs: 0"), "{output}");
    let last = output.lines().last().unwrap();
    assert!(last.starts_with("R8 conditions: not met: "), "{last}");
    assert!(last.contains("the store has 300 records"), "{last}");
    assert!(last.contains("R8 needs 50000"), "{last}");
    assert!(last.contains("105 searches"), "{last}");
    assert!(last.contains("R8 needs 200"), "{last}");
    assert!(last.contains("is not the pinned"), "{last}");
    assert!(!last.contains("worker"), "{last}");
    assert!(!last.contains("fell back"), "{last}");
    assert!(!last.contains("failed during"), "{last}");
    assert!(!last.contains("pending or running"), "{last}");
}

#[test]
fn findings_out_of_range_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let mut command = ck_command(temp.path());
    command.args(["bench", "run", "--findings", "51"]);
    let finished = run_with_timeout(&mut command, 30);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(
        stderr_of(&finished.output).contains("0 to 50"),
        "{}",
        stderr_of(&finished.output)
    );
}

#[test]
fn bench_run_needs_ready_embeddings() {
    let server = TestServer::start_with_config("[embedding]\nmodel = \"none\"\n");
    let mut run = ck_command(server.root());
    run.args(["bench", "run"])
        .env("CK_SERVER", server.url())
        .env("CK_TOKEN", server.token());
    let started = std::time::Instant::now();
    let finished = run_with_timeout(&mut run, 15);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(
        stderr_of(&finished.output).contains("embedding is not ready: disabled"),
        "{}",
        stderr_of(&finished.output)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}
