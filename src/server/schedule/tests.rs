use std::path::Path;
use std::time::{Duration, Instant};

use super::{clean_message, run_export};

#[test]
fn run_export_kills_a_hung_child() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("hung.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho $$ > {}\nsleep 30 & echo $! > {}\nwait\n",
            temp.path().join("pid").display(),
            temp.path().join("bg").display()
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    let started = Instant::now();

    let error = run_export(&script, Path::new("/tmp/x.db"), temp.path(), false, 1).unwrap_err();

    assert_eq!(error, "timed out after 1 s");
    // The child sleeps 30 s: well under that proves the kill, and a loaded
    // shared machine does not make this a flake.
    assert!(started.elapsed() < Duration::from_secs(15));
    let pid: u32 = std::fs::read_to_string(temp.path().join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    if let Ok(bg) = std::fs::read_to_string(temp.path().join("bg")) {
        let bg: u32 = bg.trim().parse().unwrap();
        let stat = std::fs::read_to_string(format!("/proc/{bg}/stat"));
        assert!(
            stat.is_err() || stat.unwrap().contains(") Z "),
            "the group child is alive"
        );
    }
}

#[test]
fn export_messages_are_cleaned() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("stub.sh");
    let token = format!("ghp_{}", "a".repeat(36));
    let api_key = format!("sk-{}", "b".repeat(24));
    let stderr = format!(
        "ck: git push failed: https://bob:{token}@example.com/x.git https://alice:hunter2pw@example.com/y.git https://opaqueCredential42@example.com/z.git {api_key}"
    );
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' '{}' >&2\nexit 2\n", stderr),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();

    let error = run_export(&script, Path::new("/tmp/x.db"), temp.path(), false, 5).unwrap_err();

    for forbidden in [
        "bob",
        "ghp_",
        "alice",
        "hunter2pw",
        "opaqueCredential42",
        "sk-",
    ] {
        assert!(!error.contains(forbidden), "{forbidden} in {error}");
    }
    assert_eq!(
        error.matches("https://[redacted]@example.com/").count(),
        3,
        "{error}"
    );
    assert!(error.chars().count() <= 500, "{error}");
    assert_eq!(error, clean_message(&error));

    let stdout = stderr.trim_start_matches("ck: git push failed: ");
    let pushed = temp.path().join("pushed.sh");
    std::fs::write(
        &pushed,
        format!(
            "#!/bin/sh\nprintf '%s\\n' 'pushed to {stdout}' '{}'\nexit 0\n",
            "x".repeat(600)
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&pushed).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&pushed, permissions).unwrap();

    let message = run_export(&pushed, Path::new("/tmp/x.db"), temp.path(), false, 5).unwrap();

    for forbidden in [
        "bob",
        "ghp_",
        "alice",
        "hunter2pw",
        "opaqueCredential42",
        "sk-",
    ] {
        assert!(!message.contains(forbidden), "{forbidden} in {message}");
    }
    assert!(
        message.starts_with("pushed to https://[redacted]@example.com/"),
        "{message}"
    );
    assert_eq!(message.chars().count(), 500, "{message}");
}
