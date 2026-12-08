mod common;

use std::path::Path;

use ck::eval::{QuestionType, load_fixture, questions};
use common::{TestServer, ck_command, run_with_timeout};

fn write_config(root: &Path, text: &str) -> std::path::PathBuf {
    let path = root.join("config").join("ck").join("server.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();

    path
}

#[test]
fn eval_prints_the_table_for_both_modes() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_config(temp.path(), "[embedding]\nmodel = \"test-hash\"\n");
    let mut command = ck_command(temp.path());
    command.args(["eval", "--config"]).arg(&path);
    let finished = run_with_timeout(&mut command, 60);

    assert!(!finished.timed_out, "ck eval timed out");
    let stdout = String::from_utf8_lossy(&finished.output.stdout);
    let code = finished.output.status.code().unwrap();
    assert!(code == 0 || code == 1, "{code}: {stdout}");
    assert!(stdout.starts_with("ck eval: fixture v1"), "{stdout}");
    assert!(stdout.contains("questions v2 ("), "{stdout}");
    for kind in QuestionType::ALL {
        assert!(stdout.contains(kind.as_str()), "{stdout}");
    }
    assert!(stdout.contains("\nall "), "{stdout}");
    for label in ["paraphrased tune", "paraphrased hold", "cross-language"] {
        assert!(stdout.contains(label), "{stdout}");
    }
    assert_eq!(stdout.matches("gate: ").count(), 4, "{stdout}");
    assert!(stdout.contains("result: "), "{stdout}");
    if stdout.contains("result: pass") {
        assert_eq!(code, 0);
    } else {
        assert_eq!(code, 1);
    }
}

#[test]
fn eval_runs_questions_v1_on_request() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_config(temp.path(), "[embedding]\nmodel = \"test-hash\"\n");
    let mut command = ck_command(temp.path());
    command
        .args(["eval", "--questions", "v1", "--config"])
        .arg(&path);
    let finished = run_with_timeout(&mut command, 60);

    assert!(!finished.timed_out, "ck eval timed out");
    let stdout = String::from_utf8_lossy(&finished.output.stdout);
    let code = finished.output.status.code().unwrap();
    assert!(code == 0 || code == 1, "{code}: {stdout}");
    assert!(stdout.contains("questions v1 (105)"), "{stdout}");
    assert!(!stdout.contains("paraphrased tune"), "{stdout}");
    assert!(!stdout.contains("paraphrased hold"), "{stdout}");
    assert!(!stdout.contains("cross-language"), "{stdout}");
}

#[test]
fn eval_rejects_an_unknown_question_set() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_config(temp.path(), "[embedding]\nmodel = \"test-hash\"\n");
    let mut command = ck_command(temp.path());
    command
        .args(["eval", "--questions", "v3", "--config"])
        .arg(&path);
    let finished = run_with_timeout(&mut command, 30);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&finished.output.stderr).contains("v1 or v2"),
        "{}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
}

#[test]
fn eval_without_an_installed_model_exits_2() {
    let temp = tempfile::tempdir().unwrap();
    let mut command = ck_command(temp.path());
    command.args(["eval"]);
    let finished = run_with_timeout(&mut command, 30);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&finished.output.stderr).contains("ck model install"),
        "{}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
}

#[test]
fn exact_id_questions_pass_with_the_model_off() {
    let server = TestServer::start_with_config("[embedding]\nmodel = \"none\"\n");
    {
        let mut store = server.store();
        load_fixture(&mut store).unwrap();
    }
    let questions = questions().unwrap();

    for question in questions
        .questions
        .iter()
        .filter(|question| question.kind == QuestionType::ExactId)
    {
        let mut path = format!("/api/v1/search?q={}&semantic=true", question.text);
        if let Some(repo) = &question.repo {
            path.push_str(&format!("&repo={repo}"));
        }
        let (status, body) = server.api("GET", &path, Some(server.token()), None);
        assert_eq!(status, 200, "{body}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["results"][0]["id"], question.expect);
        assert_eq!(body["fallback"], true);
    }
}
