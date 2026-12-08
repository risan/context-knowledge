mod common;

use std::path::Path;

use common::{ck_command, run_with_timeout};

fn write_server_config(root: &Path, text: &str) -> std::path::PathBuf {
    let path = root.join("config").join("ck").join("server.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();

    path
}

#[test]
fn model_install_from_a_wrong_dir_exits_2() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(source.join("onnx")).unwrap();
    for (name, size) in [
        ("tokenizer.json", 17_082_730_u64),
        ("onnx/model_quantized.onnx", 118_308_185_u64),
    ] {
        let file = std::fs::File::create(source.join(name)).unwrap();
        file.set_len(size).unwrap();
    }

    let mut command = ck_command(temp.path());
    command.args(["model", "install", "--from"]).arg(&source);
    let finished = run_with_timeout(&mut command, 30);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&finished.output.stderr);
    assert!(stderr.contains("sha256"), "{stderr}");

    let model_dir = temp
        .path()
        .join("data")
        .join("ck")
        .join("models")
        .join("multilingual-e5-small");
    if model_dir.exists() {
        for entry in std::fs::read_dir(&model_dir).unwrap() {
            let name = entry.unwrap().file_name();
            assert!(
                name == "tokenizer.json" || name == "model_quantized.onnx",
                "unexpected file {name:?}"
            );
            assert!(
                !name.to_string_lossy().ends_with(".part"),
                "a .part file was left behind"
            );
        }
    }
}

#[test]
fn model_install_with_model_none_exits_2() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_server_config(temp.path(), "[embedding]\nmodel = \"none\"\n");

    let mut command = ck_command(temp.path());
    command.args(["model", "install", "--config"]).arg(&path);
    let finished = run_with_timeout(&mut command, 30);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&finished.output.stderr).contains("nothing to install"),
        "{}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
}
