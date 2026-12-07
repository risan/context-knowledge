use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use crate::portable::format;

const MANAGED: [&str; 3] = ["ck-export.toml", "records", "history"];

pub struct Commit {
    pub id: String,
    pub subject: String,
}

fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_TERMINAL_PROMPT", "0");

    command
}

fn run_git(dir: &Path, args: &[&str]) -> Result<Output, String> {
    git_command(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run git: {error}"))
}

fn one_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn git_error(output: &Output) -> String {
    let message = one_line(&output.stderr);
    if message.is_empty() {
        "git failed".to_string()
    } else {
        message
    }
}

fn split_z(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).to_string())
        .collect()
}

fn is_managed(path: &str) -> bool {
    path == MANAGED[0] || path.starts_with("records/") || path.starts_with("history/")
}

fn pathspecs(dir: &Path) -> Result<Vec<String>, String> {
    let mut list = Vec::new();
    for path in MANAGED {
        let exists = std::fs::symlink_metadata(dir.join(path)).is_ok();
        let tracked = {
            let output = run_git(dir, &["ls-files", "-z", "--", path])?;
            if !output.status.success() {
                return Err(git_error(&output));
            }
            !output.stdout.is_empty()
        };
        if exists || tracked {
            list.push(path.to_string());
        }
    }

    Ok(list)
}

pub fn check_push_target(dir: &Path) -> Result<(), String> {
    let canonical = std::fs::canonicalize(dir).map_err(|_| {
        format!(
            "export directory {} does not exist; clone the export repository there first",
            dir.display()
        )
    })?;

    let top = run_git(dir, &["rev-parse", "--show-toplevel"])?;
    let repo_message = format!(
        "{} must be the top directory of a Git repository (git clone <remote> {})",
        dir.display(),
        dir.display()
    );
    if !top.status.success() {
        return Err(repo_message);
    }
    let top_text = String::from_utf8_lossy(&top.stdout).trim().to_string();
    match std::fs::canonicalize(&top_text) {
        Ok(top_path) if top_path == canonical => {}
        _ => return Err(repo_message),
    }

    let origin = run_git(dir, &["remote", "get-url", "origin"])?;
    if !origin.status.success() {
        return Err(format!(
            "{} has no origin remote; ck export --push pushes to origin",
            dir.display()
        ));
    }

    // --no-renames: a staged rename into records/ must still show its source.
    let staged = run_git(
        dir,
        &["diff", "--cached", "--name-only", "--no-renames", "-z"],
    )?;
    if !staged.status.success() {
        return Err(git_error(&staged));
    }
    for path in split_z(&staged.stdout) {
        if !is_managed(&path) {
            return Err(format!(
                "{} has staged changes outside the export ({}); commit or unstage them first",
                dir.display(),
                path
            ));
        }
    }

    Ok(())
}

fn hash_objects(dir: &Path, paths: &[String]) -> Result<Vec<String>, String> {
    let mut command = git_command(dir);
    command
        .args(["hash-object", "--no-filters", "--stdin-paths"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot run git: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "cannot write to git".to_string())?;
    let owned = paths.to_vec();

    let (written, output) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> std::io::Result<()> {
            for path in &owned {
                writeln!(stdin, "{path}")?;
            }

            Ok(())
        });
        let output = child.wait_with_output();
        let written = writer.join().expect("the git writer thread panicked");

        (written, output)
    });
    written.map_err(|error| format!("cannot write to git: {error}"))?;
    let output = output.map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(git_error(&output));
    }

    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

pub fn commit_all(dir: &Path, titles: &BTreeMap<String, String>) -> Result<Option<Commit>, String> {
    let pathspecs = pathspecs(dir)?;
    if pathspecs.is_empty() {
        return Ok(None);
    }
    let mut add = vec!["add", "-A", "--force", "--"];
    add.extend(pathspecs.iter().map(String::as_str));
    let added = run_git(dir, &add)?;
    if !added.status.success() {
        return Err(git_error(&added));
    }

    let mut list = vec!["ls-files", "-s", "-z", "--"];
    list.extend(pathspecs.iter().map(String::as_str));
    let listing = run_git(dir, &list)?;
    if !listing.status.success() {
        return Err(git_error(&listing));
    }
    let mut entries = Vec::new();
    for record in split_z(&listing.stdout) {
        let Some((meta, path)) = record.split_once('\t') else {
            continue;
        };
        let fields: Vec<&str> = meta.split(' ').collect();
        if fields.len() < 2 {
            continue;
        }
        entries.push((fields[1].to_string(), path.to_string()));
    }
    entries.sort_by_key(|(_, path)| !path.starts_with("records/"));
    let paths: Vec<String> = entries.iter().map(|(_, path)| path.clone()).collect();
    let hashes = hash_objects(dir, &paths)?;
    if hashes.len() != entries.len() {
        return Err("git hash-object returned an unexpected result".to_string());
    }
    for ((blob, path), hash) in entries.iter().zip(hashes) {
        if blob != &hash {
            return Err(format!(
                "git would change the bytes of {path} (check .git/info/attributes); nothing was committed"
            ));
        }
    }

    let diff = run_git(dir, &["diff", "--cached", "--quiet"])?;
    match diff.status.code() {
        Some(0) => return Ok(None),
        Some(1) => {}
        _ => return Err(git_error(&diff)),
    }

    let changes_output = run_git(
        dir,
        &["diff", "--cached", "--name-status", "--no-renames", "-z"],
    )?;
    if !changes_output.status.success() {
        return Err(git_error(&changes_output));
    }
    let tokens = split_z(&changes_output.stdout);
    let mut changes = Vec::new();
    for pair in tokens.chunks(2) {
        if let [status, path] = pair {
            changes.push((status.clone(), path.clone()));
        }
    }
    let (subject, body) = summary(&changes, titles);

    let mut commit = Vec::new();
    let name = run_git(dir, &["config", "--get", "user.name"])?;
    let email = run_git(dir, &["config", "--get", "user.email"])?;
    if !name.status.success() || !email.status.success() {
        commit.extend(["-c", "user.name=ck", "-c", "user.email=ck@localhost"]);
    }
    commit.extend(["commit", "-q", "-m"]);
    commit.push(subject.as_str());
    if !body.is_empty() {
        commit.push("-m");
        commit.push(body.as_str());
    }
    let committed = run_git(dir, &commit)?;
    if !committed.status.success() {
        return Err(git_error(&committed));
    }

    let id = run_git(dir, &["rev-parse", "--short", "HEAD"])?;
    if !id.status.success() {
        return Err(git_error(&id));
    }

    Ok(Some(Commit {
        id: String::from_utf8_lossy(&id.stdout).trim().to_string(),
        subject,
    }))
}

pub fn summary(
    changes: &[(String, String)],
    titles: &BTreeMap<String, String>,
) -> (String, String) {
    #[derive(Default)]
    struct ChangeSet {
        added: bool,
        removed: bool,
        updated: bool,
    }

    let mut by_id: BTreeMap<String, ChangeSet> = BTreeMap::new();
    for (status, path) in changes {
        if !path.starts_with("records/") {
            continue;
        }
        let Some(name) = Path::new(path).file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(id) = format::id_from_record_file_name(name) else {
            continue;
        };
        let entry = by_id.entry(id.to_string()).or_default();
        match status.as_str() {
            "A" => entry.added = true,
            "D" => entry.removed = true,
            "M" | "T" => entry.updated = true,
            _ => {}
        }
    }

    let mut added = 0;
    let mut updated = 0;
    let mut removed = 0;
    let mut lines: Vec<String> = Vec::new();
    for (id, change) in by_id {
        if change.added && change.removed {
            updated += 1;
            lines.push(format!(
                "updated {id} {}",
                titles.get(&id).cloned().unwrap_or_default()
            ));
        } else if change.added {
            added += 1;
            lines.push(format!(
                "added {id} {}",
                titles.get(&id).cloned().unwrap_or_default()
            ));
        } else if change.removed {
            removed += 1;
            lines.push(format!("removed {id}"));
        } else {
            updated += 1;
            lines.push(format!(
                "updated {id} {}",
                titles.get(&id).cloned().unwrap_or_default()
            ));
        }
    }

    let subject = format!("ck export: {added} added, {updated} updated, {removed} removed");
    let mut body_lines = lines;
    if body_lines.len() > 50 {
        let extra = body_lines.len() - 50;
        body_lines.truncate(50);
        body_lines.push(format!("and {extra} more"));
    }
    let body = body_lines.join("\n");

    (subject, body)
}

pub fn push(dir: &Path) -> Result<(), String> {
    let head = run_git(dir, &["rev-parse", "--verify", "-q", "HEAD"])?;
    if !head.status.success() {
        return Ok(());
    }
    let pushed = run_git(dir, &["push", "-q", "origin", "HEAD"])?;
    if !pushed.status.success() {
        return Err(format!(
            "git push failed: {}; the export is committed locally and the next ck export --push pushes it",
            git_error(&pushed)
        ));
    }

    Ok(())
}
