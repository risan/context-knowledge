use std::process::Command;

fn ck() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ck"))
}

#[test]
fn version_prints_package_version() {
    let output = ck().arg("--version").output().unwrap();

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ck 0.1.0");
}

#[test]
fn unknown_flag_exits_2() {
    let output = ck().arg("--bogus").output().unwrap();

    assert_eq!(output.status.code(), Some(2));
}
